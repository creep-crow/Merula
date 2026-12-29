// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
//! Owned native packet consumption; the caller remains responsible for stream routing.
use crate::capture_input::{CaptureInput, MAX_OBJECTS, Property};
use crate::olr_input::{State, coordinates};
use crate::raw_tap as telemetry;
use crate::ring_queue::{RingQueue, TryPopError, TryPushError};
use aom_roar::*;
use std::{
    ffi::{CStr, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    slice,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

use crate::compact_storage::{BED_CHANNELS, CompactStorage, LaneKind, ObjectKey, PreparedLane};
use nsp_binaural::{BedChannel, MAX_BED_CHANNELS};
const COMPACT_OBJECTS: usize = crate::compact_storage::OBJECTS;
const COMPACT_SLOTS: usize = COMPACT_OBJECTS + BED_CHANNELS * crate::unified_input::LANES;
const _: () = assert!(crate::unified_input::LANES <= u16::BITS as usize);
pub(crate) const SOURCE_LEASE_DISCONTINUITY: u64 = 1 << 63;

fn unpack_source_lease(raw: u64) -> (u64, bool) {
    (
        raw & !SOURCE_LEASE_DISCONTINUITY,
        raw & SOURCE_LEASE_DISCONTINUITY != 0,
    )
}

fn compact_lane(lane: usize) -> (LaneKind, usize) {
    if lane < crate::unified_input::PCM {
        (LaneKind::Bed, lane)
    } else {
        (LaneKind::Pcm, lane - crate::unified_input::PCM)
    }
}

struct Expansion {
    requested: AtomicUsize,
    ready: Arc<AtomicUsize>,
    skipped: AtomicU64,
    object_budget_drops: Arc<AtomicU64>,
    request: Option<SyncSender<usize>>,
    worker: Option<JoinHandle<()>>,
}

impl Expansion {
    fn new(frames: usize) -> (Self, Receiver<PreparedLane>) {
        let initial = (1 << crate::compact_storage::INITIAL_LANES) - 1;
        let ready = Arc::new(AtomicUsize::new(
            initial | initial << crate::unified_input::PCM,
        ));
        let published = ready.clone();
        let (request, requests) = mpsc::sync_channel(crate::unified_input::LANES);
        let (prepared, prepared_rx) = mpsc::sync_channel(crate::unified_input::LANES);
        let worker = thread::spawn(move || {
            while let Ok(lane) = requests.recv() {
                let (kind, index) = compact_lane(lane);
                let buffer = PreparedLane::new(kind, index, frames).unwrap();
                if prepared.send(buffer).is_err() {
                    break;
                }
                published.fetch_or(1 << lane, Ordering::Release);
            }
        });
        (
            Self {
                requested: AtomicUsize::new(0),
                ready,
                skipped: AtomicU64::new(0),
                object_budget_drops: Arc::new(AtomicU64::new(0)),
                request: Some(request),
                worker: Some(worker),
            },
            prepared_rx,
        )
    }

    fn admits(&self, lane: usize) -> bool {
        let bit = 1 << lane;
        if self.ready.load(Ordering::Acquire) & bit != 0 {
            return true;
        }
        if self.requested.fetch_or(bit, Ordering::Relaxed) & bit == 0
            && self.request.as_ref().unwrap().try_send(lane).is_err()
        {
            self.requested.fetch_and(!bit, Ordering::Relaxed);
        }
        self.skipped.fetch_add(1, Ordering::Relaxed);
        false
    }
}

impl Drop for Expansion {
    fn drop(&mut self) {
        self.request.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

const SLOTS: usize = MAX_OBJECTS;
const PCM_CHANNELS: usize = MAX_BED_CHANNELS;
const SPATIAL_SLOTS: usize = SLOTS * crate::unified_input::PCM;
const RENDER_SLOTS: usize = SPATIAL_SLOTS + PCM_CHANNELS * crate::unified_input::PCM_LANES;

fn source_slot(lane: usize, local_slot: usize) -> usize {
    if lane < crate::unified_input::PCM {
        lane * SLOTS + local_slot
    } else {
        SPATIAL_SLOTS + (lane - crate::unified_input::PCM) * PCM_CHANNELS + local_slot
    }
}

fn slot_source(slot: usize) -> (usize, usize) {
    if slot < SPATIAL_SLOTS {
        (slot / SLOTS, slot % SLOTS)
    } else {
        let pcm_slot = slot - SPATIAL_SLOTS;
        (
            crate::unified_input::PCM + pcm_slot / PCM_CHANNELS,
            pcm_slot % PCM_CHANNELS,
        )
    }
}
#[derive(Clone, Copy, Default)]
struct TapSlot {
    source: Option<usize>,
    source_generation: u64,
    generation: u64,
}

struct UnifiedTapIds {
    slots: [TapSlot; SLOTS],
    lookup: Vec<Option<usize>>,
}

impl UnifiedTapIds {
    fn assign(&mut self, occupied: &[usize], states: &[State]) {
        let mut present = [false; RENDER_SLOTS];
        for &source in occupied {
            present[source] = true;
        }
        for entry in &mut self.slots {
            if let Some(source) = entry.source.filter(|&source| !present[source]) {
                self.lookup[source] = None;
                entry.source = None;
            }
        }
        let mut free = [0; SLOTS];
        let mut free_count = 0;
        for (i, entry) in self.slots.iter().enumerate().rev() {
            if entry.source.is_none() {
                free[free_count] = i;
                free_count += 1;
            }
        }
        for &source in occupied {
            let slot = match self.lookup[source] {
                Some(slot) => slot,
                None => {
                    free_count -= 1;
                    let slot = free[free_count];
                    self.lookup[source] = Some(slot);
                    slot
                }
            };
            let entry = &mut self.slots[slot];
            if entry.source != Some(source) || entry.source_generation != states[source].generation
            {
                entry.generation += 1;
                entry.source = Some(source);
                entry.source_generation = states[source].generation;
            }
        }
    }
}
#[link(name = "avrt")]
unsafe extern "system" {
    fn AvSetMmThreadCharacteristicsW(name: *const u16, index: *mut u32) -> *mut c_void;
    fn AvSetMmThreadPriority(handle: *mut c_void, priority: i32) -> i32;
    fn AvRevertMmThreadCharacteristics(handle: *mut c_void) -> i32;
}
struct RenderTask {
    handle: *mut c_void,
}
impl RenderTask {
    fn register(&mut self) -> (bool, bool) {
        // AvSetMmThreadCharacteristicsW expects a NUL-terminated UTF-16 task name.
        const ASCII: &[u8] = b"Pro Audio\0";
        const NAME: [u16; ASCII.len()] = {
            let mut name = [0; ASCII.len()];
            let mut i = 0;
            while i < ASCII.len() {
                name[i] = ASCII[i] as u16;
                i += 1;
            }
            name
        };
        let mut index = 0;
        self.handle = unsafe { AvSetMmThreadCharacteristicsW(NAME.as_ptr(), &mut index) };
        let registered = !self.handle.is_null();
        let priority = registered && unsafe { AvSetMmThreadPriority(self.handle, 0) } != 0;
        (registered, priority)
    }
}
impl Drop for RenderTask {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                AvRevertMmThreadCharacteristics(self.handle);
            }
        }
    }
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryPerformanceCounter(value: *mut i64) -> i32;
    fn QueryPerformanceFrequency(value: *mut i64) -> i32;
    fn GetCurrentThreadId() -> u32;
    fn GetModuleHandleExW(flags: u32, address: *const c_void, module: *mut *mut c_void) -> i32;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
}
type TraceMark = unsafe extern "C" fn(*mut c_void, u32, u64, u64, u64);
#[repr(u32)]
pub(crate) enum TraceEvent {
    PcmSubmit = 1,
    RenderBegin = 2,
    RenderEnd = 3,
    WriterBegin = 4,
    DspEnd = 5,
    IngressDrop = 9,
    RenderTick = 10,
    Scheduling = 11,
}
#[derive(Clone, Copy)]
pub(crate) struct PcmTrace {
    callback: TraceMark,
    context: usize,
}
impl PcmTrace {
    fn from_sink(publish: crate::output_pool::Publish, context: *mut c_void) -> Option<Self> {
        if context.is_null() {
            return None;
        }
        let mut module = std::ptr::null_mut();
        // FROM_ADDRESS | UNCHANGED_REFCOUNT. The host keeps the sink DLL loaded
        // until both pipeline workers have joined, as with the publish pointer.
        if unsafe { GetModuleHandleExW(0x6, publish as *const c_void, &mut module) } == 0 {
            return None;
        }
        let mark = unsafe { GetProcAddress(module, c"nsp_wasapi_trace_mark".as_ptr()) };
        if mark.is_null() {
            return None;
        }
        let callback = unsafe { std::mem::transmute::<*mut c_void, TraceMark>(mark) };
        Some(Self {
            callback,
            context: context as usize,
        })
    }
    pub(crate) fn mark(self, event: TraceEvent, sequence: u64, a: u64, b: u64) {
        unsafe { (self.callback)(self.context as *mut c_void, event as u32, sequence, a, b) }
    }
}
fn qpc_ns() -> u64 {
    static HZ: OnceLock<u64> = OnceLock::new();
    let hz = *HZ.get_or_init(|| {
        let mut n = 0;
        assert_ne!(unsafe { QueryPerformanceFrequency(&mut n) }, 0);
        assert!(n > 0);
        n as u64
    });
    let mut n = 0;
    assert_ne!(unsafe { QueryPerformanceCounter(&mut n) }, 0);
    ((n as u128 * 1_000_000_000) / hz as u128) as u64
}
const BED_ID: u32 = 10000;
// Legacy ROAR Layout714 and the joint upmixer deliberately retain their
// twelve-plane ABI. SceneIngest accepts every native bed in BED_8144.
#[cfg(test)]
const BED_TYPES: [u32; 12] = [2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096];
#[derive(Default)]
struct Mapping {
    packets: u64,
    frames: u64,
    creates: u64,
    retires: u64,
    updates: u64,
    unknown: u64,
    max_dynamic: usize,
    max_static: usize,
    discontinuities: u64,
    resync_count: u64,
}
#[derive(Clone, Copy, Default)]
struct BlockDiscontinuity {
    seq_gap: bool,
    accepted_lanes: u16,
    discontinuous_lanes: u16,
}

/// ROAR's OLR mode and its dedicated adapter; not a generic ROAR engine.
#[path = "input/scene_ingest.rs"]
mod scene_ingest;
use scene_ingest::{DecodedBlock, SceneIngest};
pub struct Engine {
    ingest: SceneIngest,
    olr: Olr,
}
struct Olr {
    layout: crate::layouts::Preset,
    rdr: RoarRenderer,
    group: GroupId,
    frames: Samples,
    grouped: bool,
    scaled: bool,
    reference: f64,
    active: Vec<u64>,
    bed_active: bool,
    signature: Option<Vec<(usize, u64)>>,
    output: Vec<f32>,
    positions: ObjectPosition,
    one_position: ObjectPosition,
}
fn err<T>(message: &str) -> Result<T, String> {
    Err(message.to_string())
}
fn oar<T>(result: Result<T, OarError>) -> Result<T, String> {
    result.map_err(|e| e.to_string())
}
impl Engine {
    fn new(
        n: u32,
        rate: u32,
        grouped: bool,
        apply_gain: bool,
        scaled: bool,
        reference: f64,
    ) -> Result<Self, String> {
        Self::new_layout(n, rate, grouped, apply_gain, scaled, reference, 714)
    }
    fn new_layout(
        n: u32,
        rate: u32,
        grouped: bool,
        apply_gain: bool,
        scaled: bool,
        reference: f64,
        code: u32,
    ) -> Result<Self, String> {
        Self::new_layout_with_storage(n, rate, grouped, apply_gain, scaled, reference, code, true)
    }
    fn new_layout_with_storage(
        n: u32,
        rate: u32,
        grouped: bool,
        apply_gain: bool,
        scaled: bool,
        reference: f64,
        code: u32,
        allocate_legacy_storage: bool,
    ) -> Result<Self, String> {
        let layout = crate::layouts::get(code)?;
        if !(1..=4096).contains(&n) || rate != 48000 || !reference.is_finite() || reference <= 0. {
            return err("Invalid native packet configuration");
        }
        let frames = oar(Samples::new(n))?;
        let mut rdr = oar(RoarRenderer::create(&oar(Config::new(
            layout.roar,
            frames,
            oar(SampleRate::new(rate))?,
        ))?))?;
        // Native capture carries one effective position per object per block,
        // without sample-offset position events. Keep ROAR's whole-block route
        // and avoid allocating sub-frame output scratch for every element.
        oar(rdr.set_object_position_metadata_unit_to_process(frames))?;
        // A receiver route binds this pipeline to one capture block. Prepare
        // once before capture; all object elements in that block share it.
        oar(rdr.prepare_olr_geometry())?;
        let group = oar(rdr.add_audio_group())?;

        Ok(Self {
            ingest: SceneIngest::new(n, apply_gain, allocate_legacy_storage),
            olr: Olr {
                layout,
                rdr,
                group,
                frames,
                grouped,
                scaled,
                reference,
                active: vec![
                    0;
                    if allocate_legacy_storage {
                        SLOTS
                    } else {
                        COMPACT_SLOTS
                    }
                ],
                bed_active: false,
                signature: None,
                output: vec![0.; layout.labels.len() * n as usize],
                positions: ObjectPosition::Cartesian(Vec::with_capacity(
                    if allocate_legacy_storage {
                        SLOTS
                    } else {
                        COMPACT_OBJECTS
                    },
                )),
                one_position: ObjectPosition::Cartesian(Vec::with_capacity(1)),
            },
        })
    }
    fn process(&mut self, seq: u64, count: usize, data: &[u8]) -> Result<&[f32], String> {
        self.process_tapped(seq, count, data, None)
    }
    fn process_tapped(
        &mut self,
        seq: u64,
        count: usize,
        data: &[u8],
        object_tap: Option<&mut telemetry::Producer>,
    ) -> Result<&[f32], String> {
        self.process_sources(seq, &[(0, count, data, 0)], object_tap, false, None)
            .map(|pcm| &*pcm)
    }

    fn enable_unified(&mut self) {
        self.ingest.enable_unified();
        self.olr.active.resize(RENDER_SLOTS, 0);
        if let ObjectPosition::Cartesian(positions) = &mut self.olr.positions {
            positions.reserve(RENDER_SLOTS);
        }
    }

    fn enable_compact(
        &mut self,
        prepared: Receiver<PreparedLane>,
        object_budget_drops: Arc<AtomicU64>,
    ) -> Result<(), String> {
        // Prepare each independent renderer before the render worker starts.
        // Future source generations reset these instances in place.
        for slot in 0..COMPACT_OBJECTS {
            oar(self.olr.rdr.add_element(
                self.olr.group,
                slot as u32 + 1,
                &AudioElementConfig::ObjectBased(oar(ObjectBasedConfig::new(1, None))?),
            ))?;
        }
        oar(self.olr.rdr.add_element(
            self.olr.group,
            BED_ID,
            &AudioElementConfig::ChannelBased(ChannelBasedConfig {
                layout: InputLayout::Layout714,
                downmix_info: None,
                rendering_config: None,
            }),
        ))?;
        self.olr.bed_active = true;
        self.ingest.enable_compact(prepared, object_budget_drops);
        Ok(())
    }
    fn process_sources(
        &mut self,
        seq: u64,
        sources: &[(usize, usize, &[u8], u64)],
        object_tap: Option<&mut telemetry::Producer>,
        unified: bool,
        upmixed_bed: Option<&[f32]>,
    ) -> Result<&mut [f32], String> {
        let olr = &mut self.olr;
        let render = move |input: &SceneIngest, block: DecodedBlock<'_>| {
            let olr = olr;
            if input.compact.is_some() {
                olr.render::<COMPACT_SLOTS, { COMPACT_OBJECTS + 1 }>(input, block, unified)
            } else {
                olr.render::<RENDER_SLOTS, { RENDER_SLOTS + 1 }>(input, block, unified)
            }
        };
        self.ingest
            .decode_sources(seq, sources, object_tap, unified, upmixed_bed, render)
    }
}
impl Olr {
    fn render<const SLOT_CAPACITY: usize, const RENDER_INPUTS: usize>(
        &mut self,
        input: &SceneIngest,
        block: DecodedBlock<'_>,
        unified: bool,
    ) -> Result<&mut [f32], String> {
        let DecodedBlock {
            dynamic,
            desired,
            lane_counts,
            seen_bed,
            ..
        } = block;
        let num_dynamic = dynamic.len();
        if let ObjectPosition::Cartesian(p) = &mut self.positions {
            p.clear();
            for &slot in dynamic {
                let position = input.states[slot]
                    .position
                    .ok_or("Missing object position")?;
                let [x, y, z] = coordinates(position, self.scaled, self.reference);
                p.push(oar(CartesianCoordinate::new(x, y, z))?);
            }
        }
        let bed_present = seen_bed.iter().any(|v| *v);
        if self.grouped {
            // Fast grouping is explicitly a stable-slot profile. Never silently reset
            // unchanged channels' interpolation when one slot changes its generation.
            if let Some(signature) = &self.signature {
                if signature.len() != num_dynamic
                    || signature.iter().zip(dynamic[..num_dynamic].iter()).any(
                        |(&(slot, generation), &now)| {
                            slot != now || generation != input.states[now].generation
                        },
                    )
                {
                    return err(
                        "Grouped profile requires stable slots/generations; use individual mode",
                    );
                }
            } else {
                if num_dynamic > 0 {
                    oar(self.rdr.add_element(
                        self.group,
                        1,
                        &AudioElementConfig::ObjectBased(oar(
                            ObjectBasedConfig::new_nsp_olr_batch(num_dynamic),
                        )?),
                    ))?;
                }
                self.signature = Some(
                    dynamic[..num_dynamic]
                        .iter()
                        .map(|&i| (i, input.states[i].generation))
                        .collect(),
                );
            }
            if num_dynamic > 0 {
                oar(self
                    .rdr
                    .update_element_positions(1, &self.positions, self.frames))?;
            }
        } else {
            for slot in 0..self.active.len() {
                let state = input.states[slot];
                let missing_source = if let Some((storage, _, _)) = &input.compact {
                    slot < COMPACT_OBJECTS
                        && storage
                            .object(slot)
                            .is_some_and(|key| lane_counts[key.lane].is_none())
                } else {
                    lane_counts[slot_source(slot).0].is_none()
                };
                let retain = desired[slot] || (unified && missing_source && state.present);
                if self.active[slot] != 0 && (!retain || self.active[slot] != state.generation) {
                    if input.compact.is_some() {
                        oar(self.rdr.reset_olr_element(slot as u32 + 1))?;
                    } else {
                        oar(self.rdr.remove_element(slot as u32 + 1))?;
                    }
                    self.active[slot] = 0;
                }
            }
            for &slot in &dynamic[..num_dynamic] {
                if self.active[slot] == 0 {
                    if input.compact.is_none() {
                        oar(self.rdr.add_element(
                            self.group,
                            slot as u32 + 1,
                            &AudioElementConfig::ObjectBased(oar(ObjectBasedConfig::new(1, None))?),
                        ))?;
                    }
                    self.active[slot] = input.states[slot].generation;
                }
            }
            let coordinates = match &self.positions {
                ObjectPosition::Cartesian(p) => p,
                _ => unreachable!(),
            };
            for (index, &slot) in dynamic[..num_dynamic].iter().enumerate() {
                if let ObjectPosition::Cartesian(v) = &mut self.one_position {
                    v.clear();
                    v.push(coordinates[index]);
                }
                oar(self.rdr.update_element_positions(
                    slot as u32 + 1,
                    &self.one_position,
                    self.frames,
                ))?;
            }
        }
        if bed_present && !self.bed_active {
            oar(self.rdr.add_element(
                self.group,
                BED_ID,
                &AudioElementConfig::ChannelBased(ChannelBasedConfig {
                    layout: InputLayout::Layout714,
                    downmix_info: None,
                    rendering_config: None,
                }),
            ))?;
            self.bed_active = true;
        }
        if !bed_present && self.bed_active && input.compact.is_none() {
            oar(self.rdr.remove_element(BED_ID))?;
            self.bed_active = false;
        }
        self.output.fill(0.);
        if num_dynamic > 0 || bed_present {
            let compact = input.compact.as_ref().map(|(storage, _, _)| storage);
            let mono: [&[f32]; SLOT_CAPACITY] = std::array::from_fn(|i| {
                if i < input.states.len() {
                    SceneIngest::block(compact, &input.pcm, input.n, i)
                } else {
                    &[]
                }
            });
            let bed_samples = input.bed_samples();
            let bed: [&[f32]; 12] =
                std::array::from_fn(|i| &bed_samples[i * input.n..(i + 1) * input.n]);
            let mut grouped_channels = [&[][..]; RENDER_INPUTS];
            if self.grouped {
                for (i, &slot) in dynamic[..num_dynamic].iter().enumerate() {
                    grouped_channels[i] = mono[slot];
                }
            }
            let dummy = oar(PlanarBufferRef::new(&mono[0..1], 1, self.frames))?;
            let mut inputs = [(0, dummy); RENDER_INPUTS];
            let mut len = 0;
            if self.grouped && num_dynamic > 0 {
                inputs[len] = (
                    1,
                    oar(PlanarBufferRef::new(
                        &grouped_channels[..num_dynamic],
                        num_dynamic,
                        self.frames,
                    ))?,
                );
                len += 1;
            }
            if !self.grouped {
                for &slot in &dynamic[..num_dynamic] {
                    inputs[len] = (
                        slot as u32 + 1,
                        oar(PlanarBufferRef::new(&mono[slot..slot + 1], 1, self.frames))?,
                    );
                    len += 1;
                }
            }
            if bed_present {
                inputs[len] = (BED_ID, oar(PlanarBufferRef::new(&bed, 12, self.frames))?);
                len += 1;
            }
            let mut chunks = self.output.chunks_exact_mut(input.n);
            let channels = self.layout.labels.len();
            let mut out: [&mut [f32]; 16] = std::array::from_fn(|_| &mut [][..]);
            for slot in out.iter_mut().take(channels) {
                *slot = chunks.next().unwrap();
            }
            let mut output = oar(PlanarBufferMut::new(
                &mut out[..channels],
                channels,
                self.frames,
            ))?;
            if (unified || input.compact.is_some()) && !self.grouped {
                oar(self.rdr.render_olr_sparse(&inputs[..len], &mut output))?;
            } else {
                oar(self.rdr.render(&inputs[..len], &mut output))?;
            }
        }
        Ok(&mut self.output)
    }
}

fn status(f: impl FnOnce() -> Result<(), String>) -> i32 {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => 0,
        Ok(Err(_)) => -22,
        Err(_) => -1000,
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn nsp_packet_create(
    n: u32,
    rate: u32,
    grouped: u32,
    gain: u32,
    scaled: u32,
    reference: f64,
) -> *mut c_void {
    catch_unwind(|| {
        Engine::new(n, rate, grouped != 0, gain != 0, scaled != 0, reference)
            .map(|e| Box::into_raw(Box::new(e)) as *mut c_void)
    })
    .ok()
    .and_then(Result::ok)
    .unwrap_or(std::ptr::null_mut())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_packet_destroy(p: *mut c_void) {
    if !p.is_null() {
        drop(unsafe { Box::from_raw(p as *mut Engine) });
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_packet_render(
    p: *mut c_void,
    seq: u64,
    count: u32,
    data: *const u8,
    len: usize,
    out: *mut f32,
    out_len: usize,
) -> i32 {
    status(|| {
        if p.is_null() || data.is_null() || out.is_null() {
            return err("Null pointer");
        }
        let e = unsafe { &mut *(p as *mut Engine) };
        if out_len != e.ingest.n * e.olr.layout.labels.len() {
            return err("Output length");
        }
        let result = e.process(seq, count as usize, unsafe {
            slice::from_raw_parts(data, len)
        })?;
        unsafe { slice::from_raw_parts_mut(out, out_len) }.copy_from_slice(result);
        Ok(())
    })
}

// Bounded native queues use preallocated packet/output buffer pools. Writer
// failure or pool exhaustion is fatal and is reflected in the final report.
pub(crate) struct Packet {
    pub(crate) lane: usize,
    pub(crate) seq: u64,
    pub(crate) count: usize,
    pub(crate) data: Vec<u8>,
    pub(crate) received: Instant,
    pub(crate) capture_ns: u64,
    pub(crate) source_lease: u64,
    pub(crate) discontinuity: bool,
    pub(crate) upmix_ticket: Option<(u64, u32)>,
    pub(crate) upmix_eligible: bool,
}
impl Packet {
    pub(crate) fn recycle(mut self, pool: &RingQueue<Vec<u8>>) {
        self.data.clear();
        let _ = pool.try_push(self.data);
    }
}
struct OutputPacket {
    data: crate::output_pool::BlockLease,
    frames: usize,
    sequence: u64,
    capture_ns: u64,
    render_ns: u64,
    queued: Instant,
}
#[derive(Clone, Copy, Debug)]
enum WriterError {
    WakeFailed(u32),
    MmcssRegisterFailed,
    LegacySinkRejected(i32),
    Pool(crate::output_pool::PoolError),
}
impl WriterError {
    fn into_message(self) -> String {
        match self {
            Self::WakeFailed(code) => format!("Writer wake failed with Win32 error {code}"),
            Self::MmcssRegisterFailed => "Output handoff MMCSS registration/priority failed".into(),
            Self::LegacySinkRejected(rc) => format!("Output sink rejected PCM: {rc}"),
            Self::Pool(err) => err.to_string(),
        }
    }
}
fn recv_output(
    queue: &RingQueue<OutputPacket>,
    wake: &crate::render_wake::RenderWake,
) -> Result<Option<OutputPacket>, u32> {
    loop {
        match queue.try_pop() {
            Ok(packet) => return Ok(Some(packet)),
            Err(TryPopError::Closed) => return Ok(None),
            Err(TryPopError::Empty) => wake.wait_until(None)?,
        }
    }
}
struct Timing {
    hist: Vec<u64>,
    count: u64,
    max: u64,
    over5: u64,
    over10: u64,
}
impl Timing {
    fn new() -> Self {
        Self {
            hist: vec![0; 50001],
            count: 0,
            max: 0,
            over5: 0,
            over10: 0,
        }
    }
    fn add(&mut self, ns: u64) {
        self.hist[((ns / 1000) as usize).min(50000)] += 1;
        self.count += 1;
        self.max = self.max.max(ns);
        self.over5 += (ns >= 5_000_000) as u64;
        self.over10 += (ns >= 10_000_000) as u64;
    }
    fn percentile(&self, q: f64) -> f64 {
        let target = (self.count as f64 * q).ceil() as u64;
        let mut sum = 0;
        for (i, &v) in self.hist.iter().enumerate() {
            sum += v;
            if sum >= target {
                return i as f64 / 1000.;
            }
        }
        0.
    }
    fn json(&self) -> String {
        format!(
            "{{\"p50\":{},\"p95\":{},\"p99\":{},\"max\":{},\"count\":{},\"atLeast5ms\":{},\"atLeast10ms\":{}}}",
            self.percentile(0.5),
            self.percentile(0.95),
            self.percentile(0.99),
            self.max as f64 / 1e6,
            self.count,
            self.over5,
            self.over10
        )
    }
}
struct Stats {
    input_packets: u64,
    // Return the session's queues to the controller with the final counters.
    retired_ingress: Option<Box<crate::unified_input::Ingress>>,
    spatial_boundary_timing: Option<[Timing; 4]>,
    processed: u64,
    tail_packets: u64,
    tail_frames: u64,
    error: Option<String>,
    mapping: Mapping,
    work: Timing,
    decode: Timing,
    metadata: Timing,
    dsp: Timing,
    queue: Timing,
    capture_render: Timing,
    render_execution: Timing,
    telemetry_publish: Timing,
    capture_publish: Timing,
    writer: Option<WriterStats>,
    mmcss_requested: bool,
    mmcss_registered: bool,
    mmcss_priority: bool,
    mmcss_reverted: bool,
    thread_id: u32,
}
const MAX_HANDOFF_TAILS: usize = 256;
struct HandoffTail {
    sequence: u64,
    capture_ns: u64,
    render_ns: u64,
    write_ns: u64,
}
struct WriterStats {
    written: u64,
    frames: u64,
    queue: Timing,
    write: Timing,
    capture_write: Timing,
    flush_ns: u64,
    tails: Vec<HandoffTail>,
    overflow: u64,
    thread_id: u32,
    mmcss_requested: bool,
    mmcss_registered: bool,
    mmcss_priority: bool,
    mmcss_reverted: bool,
}
impl WriterStats {
    fn new() -> Self {
        Self {
            written: 0,
            frames: 0,
            queue: Timing::new(),
            write: Timing::new(),
            capture_write: Timing::new(),
            flush_ns: 0,
            tails: Vec::with_capacity(MAX_HANDOFF_TAILS),
            overflow: 0,
            thread_id: 0,
            mmcss_requested: false,
            mmcss_registered: false,
            mmcss_priority: false,
            mmcss_reverted: false,
        }
    }

    fn record_handoff(&mut self, sample: HandoffTail) {
        let elapsed = sample.write_ns.saturating_sub(sample.capture_ns);
        self.capture_write.add(elapsed);
        if elapsed >= 5_000_000 {
            if self.tails.len() < MAX_HANDOFF_TAILS {
                self.tails.push(sample);
            } else {
                self.overflow += 1;
            }
        }
    }

    // Serialize only on the control caller after joining both workers.
    fn append_timing(&self, report: &mut String, capture_render: &Timing) {
        use std::fmt::Write;
        write!(
            report,
            concat!(
                ",\"fullTiming\":{{\"captureToRenderMs\":{},\"writerQueueMs\":{},",
                "\"bufferedWriteMs\":{},\"captureToBufferedWriteMs\":{},",
                "\"finalFlushSyncMs\":{},\"tails\":["
            ),
            capture_render.json(),
            self.queue.json(),
            self.write.json(),
            self.capture_write.json(),
            self.flush_ns as f64 / 1e6,
        )
        .unwrap();
        for (i, t) in self.tails.iter().enumerate() {
            if i != 0 {
                report.push(',');
            }
            write!(
                report,
                "{{\"sequence\":{},\"captureQpcNs\":{},\"renderQpcNs\":{},\"writeQpcNs\":{}}}",
                t.sequence, t.capture_ns, t.render_ns, t.write_ns
            )
            .unwrap();
        }
        write!(
            report,
            concat!(
                "],\"tailOverflow\":{},\"scope\":\"QPC capture through render-ready and ",
                "pre-DSP side-tap enqueue; legacy bufferedWriteMs names measure handoff ",
                "work, not disk or device completion\"}}"
            ),
            self.overflow
        )
        .unwrap();
    }
}
impl Stats {
    fn new() -> Self {
        Self {
            input_packets: 0,
            retired_ingress: None,
            spatial_boundary_timing: None,
            processed: 0,
            tail_packets: 0,
            tail_frames: 0,
            error: None,
            mapping: Mapping::default(),
            work: Timing::new(),
            decode: Timing::new(),
            metadata: Timing::new(),
            dsp: Timing::new(),
            queue: Timing::new(),
            capture_render: Timing::new(),
            render_execution: Timing::new(),
            telemetry_publish: Timing::new(),
            capture_publish: Timing::new(),
            writer: None,
            mmcss_requested: false,
            mmcss_registered: false,
            mmcss_priority: false,
            mmcss_reverted: false,
            thread_id: 0,
        }
    }
}
// ROAR is the backend; this integration currently exposes only its OLR mode.
#[path = "render/backend.rs"]
mod backend;
#[path = "render/binaural.rs"]
mod binaural;
#[path = "observability/post_dsp.rs"]
mod post_dsp;
use backend::{Backend, OutputLayout, RoarMode, StageLaneState};

struct Pipeline {
    layout: OutputLayout,
    progress: Arc<post_dsp::Progress>,
    recording: Arc<Mutex<String>>,
    lira: bool,
    notebook_post: bool,
    live_binaural: Option<Arc<binaural::BinauralLiveControl>>,
    // Serialize control writers across DSP, convolution and renderer settings.
    // Neither audio worker nor the pose/metrics paths acquire this mutex.
    output_updates: Arc<Mutex<()>>,
    scaled: bool,
    reference: f64,
    sink: Arc<Mutex<OutputBinding>>,
    pool_sink: Arc<Mutex<Option<crate::output_pool::Sink>>>,
    live_dsp: Arc<Mutex<Option<Arc<crate::output_processing::LiveControl>>>>,
    live_conv: Arc<Mutex<Option<Arc<crate::convolution::ConvolutionLiveControl>>>>,
    test_signal: Arc<Mutex<Option<Arc<crate::output_processing::TestSignalControl>>>>,
    #[cfg(feature = "aoip-output")]
    aoip: Option<Arc<crate::output_pool::aoip_source::Metrics>>,
    telemetry: Arc<telemetry::Control>,
    object_telemetry: Arc<telemetry::Control>,
    tx: Option<Arc<RingQueue<Packet>>>,
    free: Arc<RingQueue<Vec<u8>>>,
    worker: Option<JoinHandle<Box<Stats>>>,
    enqueued: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    backpressure_drops: Arc<AtomicU64>,
    failed: Arc<AtomicU64>,
    capacity: usize,
    n: usize,
    report: String,
    unified: bool,
    inputs: [InputHandle; crate::unified_input::LANES],
    unified_stats: Arc<UnifiedStats>,
    expansion: Option<Expansion>,
    hardware_volume_db: Arc<AtomicU64>,
    trace: Arc<OnceLock<PcmTrace>>,
    render_wake: Arc<crate::render_wake::RenderWake>,
    primary_request: Arc<AtomicUsize>,
}
struct InputHandle {
    pipeline: usize,
    lane: usize,
}

#[derive(Default)]
struct UnifiedStats {
    source_blocks: [AtomicU64; crate::unified_input::LANES],
    mixed_blocks: AtomicU64,
    discarded: AtomicU64,
    upmix_loaded: bool,
    upmixed: AtomicU64,
    upmixed_with_spatial: AtomicU64,
    upmix_fallback: AtomicU64,
    spatial_windows: [AtomicU64; 5],
    spatial_incomplete: AtomicU64,
    spatial_late: AtomicU64,
    spatial_duplicates: AtomicU64,
    spatial_untimed: AtomicU64,
    spatial_window_closures: [AtomicU64; 4],
    primary_same: [AtomicU64; crate::unified_input::LANES],
    primary_previous: [AtomicU64; crate::unified_input::LANES],
    primary_dropped: [AtomicU64; crate::unified_input::LANES],
    spatial_over_with_late_input: AtomicU64,
    output_pool_acquire_max_ns: AtomicU64,
    object_tap_truncated_records: AtomicU64,
    object_tap_truncated_blocks: AtomicU64,
}
type SinkCallback = unsafe extern "C" fn(*mut c_void, u64, *const f32, u32, u32) -> i32;
#[derive(Clone, Copy)]
struct OutputSink {
    callback: SinkCallback,
    context: usize,
}
enum OutputBinding {
    Open,
    Legacy(OutputSink),
    Claimed,
}
impl OutputBinding {
    fn claim(&mut self) -> Option<OutputSink> {
        match std::mem::replace(self, Self::Claimed) {
            Self::Legacy(sink) => Some(sink),
            Self::Open => None,
            Self::Claimed => unreachable!("only the writer claims the output once"),
        }
    }
}
impl Pipeline {
    #[cfg(any(feature = "aoip-output", test))]
    fn validate_aoip_layout(&self, channels: u32) -> Result<(), String> {
        if self.notebook_post
            || self.live_binaural.is_some()
            || channels as usize != self.layout.channels
        {
            return err("AoIP requires a core output layout");
        }
        Ok(())
    }

    fn new(n: u32, capacity: usize, grouped: bool, gain: bool, path: &str) -> Result<Self, String> {
        Self::with_position_mapping(n, capacity, grouped, gain, false, 1., path)
    }
    fn with_position_mapping(
        n: u32,
        capacity: usize,
        grouped: bool,
        gain: bool,
        scaled: bool,
        reference: f64,
        path: &str,
    ) -> Result<Self, String> {
        let engine = Backend::Roar(RoarMode::Olr(Engine::new(
            n, 48000, grouped, gain, scaled, reference,
        )?));
        Self::with_backend(n, capacity, scaled, reference, path, engine)
    }
    fn with_backend(
        n: u32,
        capacity: usize,
        scaled: bool,
        reference: f64,
        path: &str,
        engine: Backend,
    ) -> Result<Self, String> {
        Self::with_recording(n, capacity, scaled, reference, path, engine, true, true)
    }
    fn with_recording(
        n: u32,
        capacity: usize,
        scaled: bool,
        reference: f64,
        path: &str,
        engine: Backend,
        record: bool,
        reliable: bool,
    ) -> Result<Self, String> {
        Self::with_ingress(
            n, capacity, scaled, reference, path, engine, record, reliable, false, None,
        )
    }
    fn with_ingress(
        n: u32,
        capacity: usize,
        scaled: bool,
        reference: f64,
        path: &str,
        engine: Backend,
        record: bool,
        reliable: bool,
        unified: bool,
        joint: Option<crate::joint::Joint>,
    ) -> Result<Self, String> {
        if !(1..=256).contains(&capacity) {
            return err("Queue capacity");
        }
        let lira = engine.is_lira();
        let live_binaural = if let Backend::Binaural(b) = &engine {
            Some(b.live.clone())
        } else {
            None
        };
        let notebook_post = matches!(&engine, Backend::Lsac(..));
        let layout = engine.layout();
        let channels = engine.channels();
        let _ = qpc_ns(); // Initialize frequency before either worker starts.
        let mut recording = if record {
            match crate::recording::Capture::file(path, n as usize * channels, channels, reliable) {
                Ok(v) => v,
                Err(e) if reliable => return Err(e),
                Err(e) => crate::recording::Capture::failed(e),
            }
        } else {
            crate::recording::Capture::disabled()
        };
        let recording_report = Arc::new(Mutex::new(recording.json()));
        let recording_result = recording_report.clone();
        let progress = Arc::new(post_dsp::Progress::new());
        let worker_progress = progress.clone();
        let writer_progress = progress.clone();
        let tx = Arc::new(RingQueue::<Packet>::new(capacity));
        let rx = Arc::clone(&tx);
        let free = Arc::new(RingQueue::<Vec<u8>>::new(capacity + 1));
        for _ in 0..capacity + 1 {
            free.try_push(Vec::with_capacity(SLOTS * (32 + n as usize * 4)))
                .ok()
                .unwrap();
        }
        let out_tx = Arc::new(RingQueue::<OutputPacket>::new(capacity));
        let out_rx = Arc::clone(&out_tx);
        let out_pool =
            crate::output_pool::BlockPool::new(capacity + 1, channels, n as usize * channels);
        #[cfg(test)]
        let rt_session_id = crate::rt_alloc::take_next_pipeline_session();
        #[cfg(test)]
        out_pool.set_rt_session_id(rt_session_id);
        let writer_pool = out_pool.clone();
        let enqueued = Arc::new(AtomicU64::new(0));
        let dropped = Arc::new(AtomicU64::new(0));
        let backpressure_drops = Arc::new(AtomicU64::new(0));
        let worker_backpressure_drops = Arc::clone(&backpressure_drops);
        let failed = Arc::new(AtomicU64::new(0));
        let worker_failed = Arc::clone(&failed);
        let worker_free = Arc::clone(&free);
        let sink = Arc::new(Mutex::new(OutputBinding::Open));
        let writer_sink = Arc::clone(&sink);
        let pool_sink = Arc::new(Mutex::new(None::<crate::output_pool::Sink>));
        let writer_pool_sink = Arc::clone(&pool_sink);
        let telemetry = telemetry::Control::output(n == 480, channels);
        let mut tap = telemetry.producer();
        let object_telemetry = telemetry::Control::objects(n == 480);
        let mut object_tap = object_telemetry.producer();
        if std::env::var("NSP_TELEMETRY").is_ok_and(|s| s == "1") {
            telemetry.enable(true);
            object_telemetry.enable(true);
        }
        let renderer_mmcss = unified
            || std::env::var("NSP_RENDER_MMCSS")
                .map(|s| s == "1")
                .unwrap_or(false);
        let unified_stats = Arc::new(UnifiedStats {
            upmix_loaded: joint.is_some(),
            ..UnifiedStats::default()
        });
        let worker_unified_stats = unified_stats.clone();
        let render_wake = Arc::new(crate::render_wake::RenderWake::new()?);
        if let Some(joint) = &joint {
            joint.set_ready_event(&render_wake);
        }
        let worker_wake = Arc::clone(&render_wake);
        let writer_wake = Arc::new(crate::render_wake::RenderWake::new()?);
        let worker_writer_wake = Arc::clone(&writer_wake);
        let primary_request = Arc::new(AtomicUsize::new(crate::unified_input::PRIMARY_NO_REQUEST));
        let worker_primary_request = primary_request.clone();
        let trace = Arc::new(OnceLock::<PcmTrace>::new());
        let writer_trace = trace.clone();
        let render_trace = trace.clone();
        // Rust's thread entry keeps the captured closure and its result live
        // above every render call. Allocate the large state before spawning
        // so neither a full Backend nor an Ingress sits on that hot stack.
        let mut engine = Box::new(engine);
        let mut ingress = unified.then(|| Box::new(crate::unified_input::Ingress::new(joint)));
        let mut packets = Box::new(std::array::from_fn(|_| None));
        let mut stats = Box::new(Stats::new());
        stats.spatial_boundary_timing = unified.then(|| std::array::from_fn(|_| Timing::new()));
        let writer_stats = WriterStats::new();
        let writer = thread::spawn(move || -> Result<WriterStats, String> {
            let mut stats = writer_stats;
            stats.thread_id = unsafe { GetCurrentThreadId() };
            let mut task = RenderTask {
                handle: std::ptr::null_mut(),
            };
            // Configuration remains open until the first packet or EOF. Claim
            // it once, even for recording-only sessions with no output sink.
            // Marking it claimed before taking the pool prevents a concurrent
            // setter from mistaking the emptied pool slot for an unbound one.
            let mut next_packet = match recv_output(&out_rx, &writer_wake) {
                Ok(packet) => packet,
                Err(code) => return Err(WriterError::WakeFailed(code).into_message()),
            };
            let legacy_sink = writer_sink.lock().unwrap().claim();
            let mut pool_sink = writer_pool_sink.lock().unwrap().take();
            let mut levels =
                writer_progress.meter(pool_sink.as_ref().is_some_and(|sink| sink.native.is_some()));
            let mut writer_error: Option<WriterError> = None;
            {
                #[cfg(test)]
                let _rt_guard = crate::rt_alloc::RoleGuard::enter_session(
                    crate::rt_alloc::Role::Writer,
                    rt_session_id,
                );
                while let Some(packet) = next_packet {
                    let begin = Instant::now();
                    if let Some(trace) = writer_trace.get() {
                        trace.mark(TraceEvent::WriterBegin, packet.sequence, 0, 0);
                    }
                    if packet.capture_ns != 0 {
                        stats.queue.add(packet.queued.elapsed().as_nanos() as u64);
                    }
                    let mut block = packet.data;
                    let valid_frames = packet.frames;
                    let valid_samples = valid_frames * channels;
                    let buf = &block.data[..valid_samples];
                    // Reliable output boundary, not a diagnostic tap. Legacy sinks
                    // borrow synchronously; pool sinks transfer a releasable lease.
                    if legacy_sink.is_some() || pool_sink.is_some() {
                        // This writer is also the reliable realtime PCM handoff.
                        // Register on its own thread only for live output, not for
                        // file-only rendering. The same writer owns pool-side DSP.
                        if !stats.mmcss_requested {
                            stats.mmcss_requested = true;
                            (stats.mmcss_registered, stats.mmcss_priority) = task.register();
                            if let Some(trace) = writer_trace.get() {
                                trace.mark(
                                    TraceEvent::Scheduling,
                                    2,
                                    stats.mmcss_registered.into(),
                                    stats.mmcss_priority.into(),
                                );
                            }
                            if !stats.mmcss_priority {
                                block.recycle();
                                writer_error = Some(WriterError::MmcssRegisterFailed);
                                break;
                            }
                        }
                        if let Some(sink) = legacy_sink {
                            let rc = unsafe {
                                (sink.callback)(
                                    sink.context as *mut c_void,
                                    stats.frames,
                                    buf.as_ptr(),
                                    valid_frames as u32,
                                    channels as u32,
                                )
                            };
                            if rc != 0 {
                                block.recycle();
                                writer_error = Some(WriterError::LegacySinkRejected(rc));
                                break;
                            }
                        }
                    }
                    // Copy only when explicitly recording. Never retain playback leases
                    // or wait for the recorder in a live session. Preserve pre-DSP PCM.
                    recording.submit(buf);
                    stats.written += 1;
                    stats.frames += valid_frames as u64;
                    if packet.capture_ns != 0 {
                        let end = qpc_ns();
                        stats.write.add(begin.elapsed().as_nanos() as u64);
                        stats.record_handoff(HandoffTail {
                            sequence: packet.sequence,
                            capture_ns: packet.capture_ns,
                            render_ns: packet.render_ns,
                            write_ns: end,
                        });
                    }
                    // Keep raw renderer recording/telemetry semantics unchanged.
                    // DSP then mutates the exclusive pool block before publication.
                    if let Some(sink) = pool_sink.as_mut() {
                        let frames = match sink.process(&mut block, valid_frames, false) {
                            Ok(frames) => frames,
                            Err(err) => {
                                block.recycle();
                                writer_error = Some(WriterError::Pool(err));
                                break;
                            }
                        };
                        levels.observe(&block.data[..frames * channels], channels);
                        if let Some(trace) = writer_trace.get() {
                            trace.mark(TraceEvent::DspEnd, packet.sequence, frames as u64, 0);
                        }
                        if let Err(err) =
                            sink.publish(block, stats.frames - frames as u64, frames, false)
                        {
                            writer_error = Some(WriterError::Pool(err));
                            break;
                        }
                    } else {
                        block.recycle();
                    }
                    next_packet = match recv_output(&out_rx, &writer_wake) {
                        Ok(packet) => packet,
                        Err(code) => {
                            writer_error = Some(WriterError::WakeFailed(code));
                            break;
                        }
                    };
                }
            }
            if let Some(err) = writer_error {
                out_rx.close();
                while let Ok(packet) = out_rx.try_pop() {
                    packet.data.recycle();
                }
                return Err(err.into_message());
            }
            if let Some(sink) = pool_sink.as_mut() {
                let mut first = stats.frames;
                loop {
                    // EOF only: bounded pool, no new tail allocation. A failed
                    // output consumer returns outstanding leases before joining.
                    let mut block = crate::output_pool::receive_tail_block(
                        &writer_pool,
                        crate::output_pool::TAIL_STALL_TIMEOUT,
                    )?;
                    assert_eq!(block.data.len(), n as usize * channels);
                    block.data.fill(0.);
                    let frames = sink
                        .process(&mut block, n as usize, true)
                        .map_err(|e| e.to_string())?;
                    if frames == 0 {
                        block.recycle();
                        break;
                    }
                    levels.observe(&block.data[..frames * channels], channels);
                    sink.publish(block, first, frames, true)
                        .map_err(|e| e.to_string())?;
                    first += frames as u64;
                }
                levels.flush();
                sink.finish()?;
            }
            // Final disk flush is outside the realtime handoff lifetime.
            if !task.handle.is_null() {
                stats.mmcss_reverted = unsafe { AvRevertMmThreadCharacteristics(task.handle) } != 0;
                if !stats.mmcss_reverted {
                    return Err("Output handoff MMCSS revert failed".into());
                }
                task.handle = std::ptr::null_mut();
            }
            // Audio handoff and all DSP tails are complete before recorder drain.
            recording.finish();
            *recording_result.lock().unwrap() = recording.json();
            if reliable && recording.incomplete() {
                return Err("Offline recording incomplete; inspect pcmRecording".into());
            }
            Ok(stats)
        });
        let worker = thread::spawn(move || {
            stats.thread_id = unsafe { GetCurrentThreadId() };
            stats.mmcss_requested = renderer_mmcss;
            let mut task = RenderTask {
                handle: std::ptr::null_mut(),
            };
            if renderer_mmcss {
                (stats.mmcss_registered, stats.mmcss_priority) = task.register();
                if !stats.mmcss_priority {
                    stats.error = Some("Renderer MMCSS registration/priority failed".into());
                    worker_failed.store(1, Ordering::Release);
                }
            }
            let mut reported_scheduling = false;
            let mut writer_closed = false;
            {
                #[cfg(test)]
                let _rt_guard = crate::rt_alloc::RoleGuard::enter_session(
                    crate::rt_alloc::Role::Worker,
                    rt_session_id,
                );
                while stats.error.is_none() {
                    if let Some(ingress) = &mut ingress {
                        match ingress.next_with_primary_control(
                            &rx,
                            &worker_free,
                            &worker_wake,
                            &render_trace,
                            &worker_primary_request,
                        ) {
                            Ok(Some(batch)) => *packets = batch,
                            Ok(None) => break,
                            Err(code) => {
                                stats.error =
                                    Some(format!("Render ingress failed with Win32 error {code}"));
                                worker_failed.store(1, Ordering::Release);
                                break;
                            }
                        }
                    } else {
                        let packet = loop {
                            match rx.try_pop() {
                                Ok(packet) => break Some(packet),
                                Err(TryPopError::Closed) => break None,
                                Err(TryPopError::Empty) => {
                                    if let Err(code) = worker_wake.wait_until(None) {
                                        stats.error = Some(format!(
                                            "Render wake failed with Win32 error {code}"
                                        ));
                                        worker_failed.store(1, Ordering::Release);
                                        break None;
                                    }
                                }
                            }
                        };
                        let Some(packet) = packet else { break };
                        packets[0] = Some(packet);
                    }
                    let first = ingress
                        .as_ref()
                        .and_then(|i| i.primary_lane)
                        .and_then(|lane| packets[lane].as_ref())
                        .or_else(|| packets.iter().flatten().next())
                        .unwrap();
                    let sequence = if unified { stats.processed } else { first.seq };
                    let trace = render_trace.get().copied();
                    if let Some(trace) = trace {
                        if !reported_scheduling {
                            trace.mark(
                                TraceEvent::Scheduling,
                                1,
                                stats.mmcss_registered.into(),
                                stats.mmcss_priority.into(),
                            );
                            reported_scheduling = true;
                        }
                        let pcm = packets[crate::unified_input::PCM]
                            .as_ref()
                            .map_or(u64::MAX, |p| p.seq);
                        trace.mark(TraceEvent::RenderBegin, sequence, pcm, 0);
                    }
                    let capture_ns = if ingress.as_ref().is_some_and(|i| i.primary_lane.is_some()) {
                        first.capture_ns
                    } else {
                        packets
                            .iter()
                            .flatten()
                            .map(|p| p.capture_ns)
                            .filter(|&t| t != 0)
                            .min()
                            .unwrap_or(0)
                    };
                    let begin = Instant::now();
                    stats.queue.add(first.received.elapsed().as_nanos() as u64);
                    if let Some((first, sealed, gate)) =
                        ingress.as_ref().and_then(|i| i.render_boundary)
                        && let Some([to_seal, after_seal, gate_wait, after_gate]) =
                            &mut stats.spatial_boundary_timing
                    {
                        to_seal.add(sealed.saturating_duration_since(first).as_nanos() as u64);
                        after_seal.add(begin.saturating_duration_since(sealed).as_nanos() as u64);
                        gate_wait.add(gate.saturating_duration_since(sealed).as_nanos() as u64);
                        after_gate.add(
                            begin.saturating_duration_since(gate.max(sealed)).as_nanos() as u64,
                        );
                    }
                    stats.input_packets += packets.iter().flatten().count() as u64;
                    let result = (|| -> Result<bool, String> {
                        let pool_begin = unified.then(Instant::now);
                        let Some(mut out) = out_pool.try_acquire() else {
                            worker_backpressure_drops.fetch_add(1, Ordering::Relaxed);
                            return Ok(false);
                        };
                        if let Some(begin) = pool_begin {
                            worker_unified_stats.output_pool_acquire_max_ns.fetch_max(
                                begin.elapsed().as_nanos().min(u64::MAX as u128) as u64,
                                Ordering::Relaxed,
                            );
                        }
                        assert_eq!(out.data.len(), n as usize * channels);
                        out.data.fill(0.);
                        let mut upmixed_bed = None;
                        let planar = if let Some(ingress) = &mut ingress {
                            let pcm = packets[crate::unified_input::PCM].as_ref();
                            upmixed_bed = pcm.and_then(|packet| ingress.upmixed_bed(packet));
                            let result = engine.process_unified(
                                sequence,
                                &packets,
                                &mut object_tap,
                                &mut out.data,
                                upmixed_bed,
                            )?;
                            if upmixed_bed.is_some() {
                                worker_unified_stats.upmixed.fetch_add(1, Ordering::Relaxed);
                                if packets[..crate::unified_input::PCM]
                                    .iter()
                                    .any(Option::is_some)
                                {
                                    worker_unified_stats
                                        .upmixed_with_spatial
                                        .fetch_add(1, Ordering::Relaxed);
                                }
                            } else if pcm.is_some_and(|packet| packet.upmix_eligible) {
                                worker_unified_stats
                                    .upmix_fallback
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                            result
                        } else {
                            engine.process_into(
                                sequence,
                                first.count,
                                &first.data,
                                &mut object_tap,
                                &mut out.data,
                            )?
                        };
                        stats
                            .render_execution
                            .add(begin.elapsed().as_nanos() as u64);
                        if let Some(trace) = trace {
                            trace.mark(
                                TraceEvent::RenderEnd,
                                sequence,
                                upmixed_bed.is_some().into(),
                                0,
                            );
                        }
                        let render_ns = if capture_ns != 0 { qpc_ns() } else { 0 };
                        worker_progress
                            .render_bytes
                            .fetch_add(out.data.len() as u64 * 4, Ordering::Release);
                        if capture_ns != 0 {
                            stats
                                .capture_render
                                .add(render_ns.saturating_sub(capture_ns));
                        }
                        // Telemetry is a separate bounded diagnostic copy. LIRA's
                        // reliable PCM already lives in the writer's output pool.
                        if tap.active() {
                            let publish_begin = Instant::now();
                            if let Some(pcm) = planar {
                                tap.publish_with_upmix(sequence, pcm, upmixed_bed);
                            } else {
                                tap.publish_interleaved(sequence, &out.data);
                            }
                            stats
                                .telemetry_publish
                                .add(publish_begin.elapsed().as_nanos() as u64);
                            if capture_ns != 0 {
                                stats
                                    .capture_publish
                                    .add(qpc_ns().saturating_sub(capture_ns));
                            }
                        }
                        match out_tx.try_push(OutputPacket {
                            data: out,
                            frames: n as usize,
                            sequence,
                            capture_ns,
                            render_ns,
                            queued: Instant::now(),
                        }) {
                            Ok(()) => {
                                worker_writer_wake.notify();
                                Ok(true)
                            }
                            Err(TryPushError::Full(pkt)) => {
                                pkt.data.recycle();
                                worker_backpressure_drops.fetch_add(1, Ordering::Relaxed);
                                Ok(false)
                            }
                            Err(TryPushError::Closed(pkt)) => {
                                pkt.data.recycle();
                                writer_closed = true;
                                Ok(false)
                            }
                        }
                    })();
                    let (truncated_records, truncated_blocks) = engine.object_tap_truncation();
                    worker_unified_stats
                        .object_tap_truncated_records
                        .store(truncated_records, Ordering::Relaxed);
                    worker_unified_stats
                        .object_tap_truncated_blocks
                        .store(truncated_blocks, Ordering::Relaxed);
                    if let Some(ingress) = &ingress {
                        if result.is_ok() {
                            for packet in packets.iter().flatten() {
                                worker_unified_stats.source_blocks[packet.lane]
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                            if packets[crate::unified_input::PCM..]
                                .iter()
                                .any(Option::is_some)
                                && packets[..crate::unified_input::PCM]
                                    .iter()
                                    .any(Option::is_some)
                            {
                                worker_unified_stats
                                    .mixed_blocks
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        worker_unified_stats
                            .discarded
                            .store(ingress.discarded, Ordering::Relaxed);
                        for (counter, count) in worker_unified_stats
                            .spatial_windows
                            .iter()
                            .zip(ingress.spatial_windows)
                        {
                            counter.store(count, Ordering::Relaxed);
                        }
                        worker_unified_stats
                            .spatial_incomplete
                            .store(ingress.spatial_incomplete, Ordering::Relaxed);
                        for (counters, values) in [
                            (&worker_unified_stats.primary_same, ingress.primary_same),
                            (
                                &worker_unified_stats.primary_previous,
                                ingress.primary_previous,
                            ),
                            (
                                &worker_unified_stats.primary_dropped,
                                ingress.primary_dropped,
                            ),
                        ] {
                            for (counter, count) in counters.iter().zip(values) {
                                counter.store(count, Ordering::Relaxed);
                            }
                        }
                        worker_unified_stats
                            .spatial_late
                            .store(ingress.spatial_late, Ordering::Relaxed);
                        worker_unified_stats
                            .spatial_duplicates
                            .store(ingress.spatial_duplicates, Ordering::Relaxed);
                        worker_unified_stats
                            .spatial_untimed
                            .store(ingress.spatial_untimed, Ordering::Relaxed);
                        for (counter, count) in worker_unified_stats
                            .spatial_window_closures
                            .iter()
                            .zip(ingress.spatial_window_closures)
                        {
                            counter.store(count, Ordering::Relaxed);
                        }
                        worker_unified_stats
                            .spatial_over_with_late_input
                            .store(ingress.spatial_over_with_late_input, Ordering::Relaxed);
                    }
                    for packet in packets.iter_mut().filter_map(Option::take) {
                        packet.recycle(&worker_free);
                    }
                    let pushed = match result {
                        Ok(pushed) => pushed,
                        Err(error) => {
                            stats.error = Some(error);
                            worker_failed.store(1, Ordering::Release);
                            break;
                        }
                    };
                    if writer_closed {
                        worker_failed.store(1, Ordering::Release);
                        break;
                    }
                    if pushed {
                        stats.processed += 1;
                        stats.work.add(begin.elapsed().as_nanos() as u64);
                        let (decode, metadata, dsp) = engine.timing();
                        stats.decode.add(decode);
                        stats.metadata.add(metadata);
                        stats.dsp.add(dsp);
                    }
                }
            }
            if writer_closed && stats.error.is_none() {
                stats.error = Some("Writer queue full or failed".to_string());
            }
            if stats.error.is_none() {
                let result = (|| -> Result<(), String> {
                    let tail = engine.finish()?;
                    if !tail.is_empty() && matches!(engine.as_ref(), Backend::Binaural(_)) {
                        crate::output_pool::limit_binaural_tail(&out_pool, capacity)?;
                    }
                    for chunk in tail.chunks(n as usize * channels) {
                        let mut out = crate::output_pool::receive_tail_block(
                            &out_pool,
                            crate::output_pool::TAIL_STALL_TIMEOUT,
                        )?;
                        assert_eq!(out.data.len(), n as usize * channels);
                        let sample_count = chunk.len();
                        out.data[..sample_count].copy_from_slice(chunk);
                        if sample_count < out.data.len() {
                            out.data[sample_count..].fill(0.);
                        }
                        let frames = sample_count / channels;
                        let mut pkt = OutputPacket {
                            data: out,
                            frames,
                            sequence: 0,
                            capture_ns: 0,
                            render_ns: 0,
                            queued: Instant::now(),
                        };
                        let tail_deadline = Instant::now() + crate::output_pool::TAIL_STALL_TIMEOUT;
                        loop {
                            match out_tx.try_push(pkt) {
                                Ok(()) => {
                                    worker_writer_wake.notify();
                                    break;
                                }
                                Err(TryPushError::Full(returned)) => {
                                    pkt = returned;
                                    if Instant::now() >= tail_deadline {
                                        pkt.data.recycle();
                                        return Err("Writer stalled during tail".to_string());
                                    }
                                    worker_writer_wake.notify();
                                    thread::sleep(std::time::Duration::from_millis(1));
                                }
                                Err(TryPushError::Closed(returned)) => {
                                    returned.data.recycle();
                                    return Err("Writer failed during tail".to_string());
                                }
                            }
                        }
                        stats.tail_packets += 1;
                        stats.tail_frames += frames as u64;
                    }
                    Ok(())
                })();
                if let Err(e) = result {
                    stats.error = Some(e);
                    worker_failed.store(1, Ordering::Release);
                }
            }
            if !task.handle.is_null() {
                stats.mmcss_reverted = unsafe { AvRevertMmThreadCharacteristics(task.handle) } != 0;
                if stats.mmcss_reverted {
                    task.handle = std::ptr::null_mut();
                } else {
                    stats.error = Some("Renderer MMCSS revert failed".into());
                    worker_failed.store(1, Ordering::Release);
                }
            }
            out_tx.close();
            worker_writer_wake.notify();
            match writer.join() {
                Ok(Ok(w)) => stats.writer = Some(w),
                Ok(Err(e)) => stats.error = Some(e),
                Err(_) => stats.error = Some("Writer panic".to_string()),
            }
            out_pool.close();
            drop(out_pool);
            if let Some(ingress) = &ingress {
                for (counter, count) in worker_unified_stats
                    .primary_dropped
                    .iter()
                    .zip(ingress.primary_dropped)
                {
                    counter.store(count, Ordering::Relaxed);
                }
                worker_unified_stats
                    .discarded
                    .store(ingress.discarded, Ordering::Relaxed);
            }
            stats.retired_ingress = ingress;
            stats.mapping = Self::finish_mapping(engine);
            stats
        });
        Ok(Self {
            progress,
            recording: recording_report,
            layout,
            lira,
            notebook_post,
            live_binaural,
            output_updates: Arc::new(Mutex::new(())),
            scaled,
            reference,
            sink,
            pool_sink,
            live_dsp: Arc::new(Mutex::new(None)),
            live_conv: Arc::new(Mutex::new(None)),
            test_signal: Arc::new(Mutex::new(None)),
            #[cfg(feature = "aoip-output")]
            aoip: None,
            telemetry,
            object_telemetry,
            tx: Some(tx),
            free,
            worker: Some(worker),
            enqueued,
            dropped,
            backpressure_drops,
            failed,
            capacity,
            n: n as usize,
            report: String::new(),
            unified,
            inputs: std::array::from_fn(|lane| InputHandle { pipeline: 0, lane }),
            unified_stats,
            expansion: None,
            hardware_volume_db: Arc::new(AtomicU64::new(f64::NAN.to_bits())),
            trace,
            render_wake,
            primary_request,
        })
    }
    // Consuming Backend by value needs space for the largest variant. Keep
    // that temporary in the shutdown frame, outside the block loop.
    #[cold]
    #[inline(never)]
    fn finish_mapping(engine: Box<Backend>) -> Mapping {
        engine.mapping()
    }

    fn finish(&mut self) {
        if let Some(tx) = self.tx.take() {
            tx.close();
        }
        self.render_wake.notify();
        let stats = match self.worker.take().unwrap().join() {
            Ok(s) => *s,
            Err(_) => {
                let mut s = Stats::new();
                s.error = Some("Renderer panic".into());
                s
            }
        };
        // The workers have joined. Reclaim both schedulers, their packet
        // scratch and the optional upmixer here, outside the render worker.
        let ingress_discarded = stats.retired_ingress.map_or(0, |i| i.discarded);
        let writer = stats.writer.unwrap_or_else(WriterStats::new);
        let enqueued = self.enqueued.load(Ordering::Acquire);
        let dropped = self.dropped.load(Ordering::Acquire);
        let backpressure_drops = self.backpressure_drops.load(Ordering::Acquire);
        let passed = enqueued > 0
            && enqueued == stats.input_packets + ingress_discarded
            && stats.processed + stats.tail_packets == writer.written
            && dropped == 0
            && backpressure_drops == 0
            && stats.error.is_none();
        let error = stats
            .error
            .map(|s| {
                format!(
                    "\"{}\"",
                    s.replace('\\', "\\\\")
                        .replace('"', "\\\"")
                        .replace('\n', "\\n")
                        .replace('\r', "\\r")
                        .replace('\t', "\\t")
                )
            })
            .unwrap_or("null".into());
        let mapping_json = if self.lira {
            "null".into()
        } else {
            format!(
                "{{\"creates\":{},\"retires\":{},\"positionUpdates\":{},\"unknownPositionBlocks\":{},\"maxDynamic\":{},\"maxStatic\":{}}}",
                stats.mapping.creates,
                stats.mapping.retires,
                stats.mapping.updates,
                stats.mapping.unknown,
                stats.mapping.max_dynamic,
                stats.mapping.max_static
            )
        };
        self.report = format!(
            "{{\"passed\":{passed},\"enqueued\":{enqueued},\"consumed\":{},\"written\":{},\"queueDropped\":{dropped},\"backpressureDrops\":{backpressure_drops},\"discontinuities\":{},\"resyncCount\":{},\"queueCapacity\":{},\"error\":{error},\"threadStopped\":true,\"processedFrames\":{},\"mapping\":{},\"workMs\":{},\"decodeMs\":{},\"metadataMs\":{},\"dspMs\":{},\"queueWaitMs\":{},\"scope\":\"Native packet worker; output serialization/enqueue included, live output handoff independent of optional best-effort recorder; histogram 1us, percentile ceiling 50ms; optional reliable output sink, device status reported by host\"}}",
            stats.processed,
            writer.written,
            stats.mapping.discontinuities,
            stats.mapping.resync_count,
            self.capacity,
            stats.mapping.frames,
            mapping_json,
            stats.work.json(),
            if self.lira {
                "null".into()
            } else {
                stats.decode.json()
            },
            if self.lira {
                "null".into()
            } else {
                stats.metadata.json()
            },
            if self.lira {
                "null".into()
            } else {
                stats.dsp.json()
            },
            stats.queue.json()
        );
        self.report.pop();
        self.report.push_str(&format!(
            ",\"pcmRecording\":{}",
            self.recording.lock().unwrap()
        ));
        self.report.push_str(&format!(
            ",\"renderStartToReadyMs\":{}",
            stats.render_execution.json()
        ));
        if let Some([to_seal, after_seal, gate_wait, after_gate]) = &stats.spatial_boundary_timing {
            self.report.push_str(&format!(",\"spatialBoundaryMs\":{{\"firstIngressToSeal\":{},\"sealToRenderStart\":{},\"gateAfterSeal\":{},\"eligibleToRenderStart\":{}}}", to_seal.json(), after_seal.json(), gate_wait.json(), after_gate.json()));
        }
        if self.unified {
            self.report.push_str(&format!(
                ",\"unifiedInput\":true,\"inputPacketsConsumed\":{},\"ingressDiscarded\":{}",
                stats.input_packets, ingress_discarded
            ));
        }
        #[cfg(feature = "aoip-output")]
        if let Some(m) = &self.aoip {
            self.report.push_str(&format!(
                ",\"aoipOutput\":{{\"mode\":\"native-pool\",\"fault\":{},\"acceptedBlocks\":{},\"recycledBlocks\":{},\"sentPackets\":{},\"overflows\":{},\"underflows\":{},\"silencePackets\":{},\"drained\":{},\"txLatencyNs\":4000000,\"clockMatching\":\"asrc-pi\",\"mmcssRegistered\":{},\"mmcssReverted\":{}}}",
                m.fault.load(Ordering::Acquire),
                m.accepted.load(Ordering::Relaxed),
                m.recycled.load(Ordering::Relaxed),
                m.sent.load(Ordering::Relaxed),
                m.overflows.load(Ordering::Relaxed),
                m.underflows.load(Ordering::Relaxed),
                m.silence_packets.load(Ordering::Relaxed),
                m.drained.load(Ordering::Acquire),
                m.mmcss_registered.load(Ordering::Acquire),
                m.mmcss_reverted.load(Ordering::Acquire),
            ));
        }
        self.report.push_str(&format!(
            ",\"outputLayout\":\"{}\",\"outputChannels\":{}",
            self.layout.id, self.layout.channels
        ));
        let (renderer, mode, delay) = if self.live_binaural.is_some() {
            (
                "binaural",
                "null",
                nsp_binaural::direct_path::REFERENCE_DELAY,
            )
        } else if self.lira {
            ("lira", "null", 512)
        } else {
            ("roar", r#""olr""#, 0)
        };
        self.report.push_str(&format!(
            r#","renderer":"{renderer}","rendererMode":{mode},"rendererDelayFrames":{delay},"rendererTailFrames":{},"outputFrames":{}"#,
            stats.tail_frames, writer.frames
        ));
        self.report.push_str(&format!(
            ",\"rendererOutputLayout\":\"{}\",\"notebookPostProcessing\":{}",
            if self.notebook_post {
                "7.1.4"
            } else {
                self.layout.id
            },
            if self.notebook_post {
                "{\"placement\":\"lsac-adapter\",\"inputChannels\":12,\"outputChannels\":2}"
            } else {
                "null"
            }
        ));
        if self.live_binaural.is_some() {
            self.report
                .push_str(",\"positionMapping\":{\"mode\":\"raw-windows-xyz\"}");
        } else if self.lira {
            self.report.push_str(",\"positionMapping\":{\"mode\":\"backend-room-projection\",\"negativeHeight\":\"floor\",\"outsideRoom\":\"uniform-extent-projection\"}");
        } else {
            self.report.push_str(&format!(",\"positionMapping\":{{\"mode\":\"{}\",\"reference\":{},\"units\":\"source-coordinate-units-per-OLR-unit\",\"physicalCalibration\":false}}", if self.scaled { "scaled" } else { "direction" }, self.reference));
        }
        self.report.push_str(&format!(",\"rendererScheduling\":{{\"threadId\":{},\"requested\":{},\"registered\":{},\"prioritySet\":{},\"reverted\":{}}}", stats.thread_id, stats.mmcss_requested, stats.mmcss_registered, stats.mmcss_priority, stats.mmcss_reverted));
        self.report.push_str(&format!(",\"outputHandoffScheduling\":{{\"threadId\":{},\"requested\":{},\"registered\":{},\"prioritySet\":{},\"reverted\":{}}}", writer.thread_id, writer.mmcss_requested, writer.mmcss_registered, writer.mmcss_priority, writer.mmcss_reverted));
        writer.append_timing(&mut self.report, &stats.capture_render);
        self.report.push_str(&format!(",\"telemetry\":{},\"objectTelemetry\":{},\"telemetryPublishMs\":{},\"captureThroughTelemetryMs\":{}}}", self.telemetry.json(), self.object_telemetry.json(), stats.telemetry_publish.json(), stats.capture_publish.json()));
    }
}

/// Control caller only, before any submit; immutable until pipeline destruction.
/// Callback PCM is borrowed only until return. Nonzero fails the output writer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_set_output_sink(
    p: *mut c_void,
    callback: Option<SinkCallback>,
    context: *mut c_void,
) -> i32 {
    status(|| {
        if p.is_null() {
            return err("Null pipeline");
        }
        let p = unsafe { &*(p as *const Pipeline) };
        if p.tx.is_none() || p.enqueued.load(Ordering::Acquire) != 0 {
            return err("Set sink before submitting PCM");
        }
        let mut sink = p.sink.lock().unwrap();
        if !matches!(*sink, OutputBinding::Open)
            || callback.is_none()
            || p.pool_sink.lock().unwrap().is_some()
        {
            return err("Output sink already set or null");
        }
        *sink = OutputBinding::Legacy(OutputSink {
            callback: callback.unwrap(),
            context: context as usize,
        });
        Ok(())
    })
}
/// Additive lease ABI. process runs on the writer's exclusively owned PCM.
/// publish success transfers one preallocated token; consumer calls release
/// exactly once after its synchronous device submit (or on abort).
/// process op 0 transforms capacity frames; op 1 drains up to capacity at EOF.
/// Rejected publish retains ownership here. Configure before any input submit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_set_pool_output(
    p: *mut c_void,
    process: Option<crate::output_pool::Process>,
    publish: Option<crate::output_pool::Publish>,
    context: *mut c_void,
) -> i32 {
    status(|| {
        if p.is_null() {
            return err("Null pipeline");
        }
        let p = unsafe { &*(p as *const Pipeline) };
        if p.tx.is_none() || p.enqueued.load(Ordering::Acquire) != 0 {
            return err("Set pool before submitting PCM");
        }
        let legacy = p.sink.lock().unwrap();
        let mut pool = p.pool_sink.lock().unwrap();
        if !matches!(*legacy, OutputBinding::Open)
            || pool.is_some()
            || process.is_none()
            || publish.is_none()
        {
            return err("Pool output already set or null");
        }
        *pool = Some(crate::output_pool::Sink {
            lsac_eq: None,
            process,
            native: None,
            destination: crate::output_pool::Destination::Device {
                publish: publish.unwrap(),
                context: context as usize,
            },
            context: context as usize,
        });
        Ok(())
    })
}
/// Native DSP is constructed on the control caller, then moved once to the
/// Rust output writer. Only the device publication callback crosses the ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_set_native_pool_output(
    p: *mut c_void,
    config: *const crate::output_processing::Config,
    publish: Option<crate::output_pool::Publish>,
    context: *mut c_void,
) -> i32 {
    unsafe {
        nsp_pipeline_set_native_pool_output_v2(p, config, publish, context, 0., std::ptr::null(), 0)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_set_native_pool_output_v2(
    p: *mut c_void,
    config: *const crate::output_processing::Config,
    publish: Option<crate::output_pool::Publish>,
    context: *mut c_void,
    reference_spl: f64,
    levels: *const nsp_lsac_adapter::loudness::Level,
    level_count: usize,
) -> i32 {
    status(|| {
        if p.is_null() || config.is_null() || publish.is_none() {
            return err("Null native output configuration");
        }
        let p = unsafe { &*(p as *const Pipeline) };
        if p.tx.is_none() || p.enqueued.load(Ordering::Acquire) != 0 {
            return err("Configure native DSP before PCM");
        }
        let legacy = p.sink.lock().unwrap();
        let mut pool = p.pool_sink.lock().unwrap();
        if !matches!(*legacy, OutputBinding::Open) || pool.is_some() {
            return err("Output already configured");
        }
        let config = unsafe { crate::output_processing::read_config_checked(config) }?;
        if config.channels as usize != p.layout.channels {
            return err("Native DSP/output channel mismatch");
        }
        let mut processor =
            crate::output_processing::Processor::new_for_output(config, p.live_binaural.is_some())?;
        let mut lsac_eq = None;
        if level_count != 0 {
            if levels.is_null() || !(2..=16).contains(&level_count) || p.layout.channels != 2 {
                return err("LSAC equal-loudness requires stereo");
            }
            let levels = unsafe { slice::from_raw_parts(levels, level_count) };
            lsac_eq = Some(nsp_lsac_adapter::loudness::Loudness::new(
                p.hardware_volume_db.clone(),
                reference_spl,
                levels,
            )?);
        }
        processor.enable_live_control(p.unified);
        let live = processor.attach_live_control();
        let live_conv = processor.attach_live_convolution();
        let test_signal = processor.attach_test_signal_control();
        if p.unified
            && let Some(trace) = PcmTrace::from_sink(publish.unwrap(), context)
        {
            let _ = p.trace.set(trace);
        }
        *p.live_dsp.lock().unwrap() = Some(live);
        *p.live_conv.lock().unwrap() = Some(live_conv);
        *p.test_signal.lock().unwrap() = Some(test_signal);
        *pool = Some(crate::output_pool::Sink {
            lsac_eq,
            process: None,
            native: Some(processor),
            destination: crate::output_pool::Destination::Device {
                publish: publish.unwrap(),
                context: context as usize,
            },
            context: context as usize,
        });
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_set_hardware_volume_db(p: *mut c_void, db: f64) {
    if let Some(p) = unsafe { p.cast::<Pipeline>().as_ref() } {
        p.hardware_volume_db.store(db.to_bits(), Ordering::Relaxed);
    }
}

/// Control caller only: validates and pushes a live output DSP configuration
/// snapshot to the running output pool processor without blocking the audio thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_update_output_dsp(
    p: *mut c_void,
    config: *const crate::output_processing::Config,
) -> i32 {
    status(|| {
        if p.is_null() || config.is_null() {
            return err("Null output DSP configuration");
        }
        let p = unsafe { &*(p as *const Pipeline) };
        let cfg = unsafe { crate::output_processing::read_config_checked(config) }?;
        cfg.validate()?;
        if cfg.channels as usize != p.layout.channels {
            return err("Native DSP/output channel mismatch");
        }
        let live = p
            .live_dsp
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .cloned()
            .ok_or_else(|| "Output DSP not configured".to_string())?;
        let _update = p.output_updates.lock().unwrap_or_else(|e| e.into_inner());
        live.publish(cfg)
    })
}

pub const CONVOLUTION_CONFIG_ABI_VERSION: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NativeConvolutionConfig {
    pub size: u32,
    pub version: u32,
    pub enabled: u32,
    pub channel_file_count: u32,
    pub gain_db: f64,
    pub global_file: *const c_char,
    pub channel_files: *const *const c_char,
}

unsafe fn build_convolution_bank(
    config: *const NativeConvolutionConfig,
    channels: usize,
) -> Result<Option<Box<crate::convolution::ConvolverBank>>, crate::convolution::ConvolutionError> {
    use crate::convolution::{
        CONVOLUTION_SAMPLE_RATE, ConvolutionError, ConvolverBank, ERR_INVALID_ARG,
    };
    let _ = CONVOLUTION_SAMPLE_RATE;
    if config.is_null() {
        return Err(ConvolutionError::new(
            ERR_INVALID_ARG,
            "Null convolution configuration",
        ));
    }
    let cfg = unsafe { &*config };
    if cfg.size as usize != std::mem::size_of::<NativeConvolutionConfig>()
        || cfg.version != CONVOLUTION_CONFIG_ABI_VERSION
        || cfg.enabled > 1
    {
        return Err(ConvolutionError::new(
            ERR_INVALID_ARG,
            "Invalid convolution configuration ABI header",
        ));
    }
    let count = cfg.channel_file_count as usize;
    if count > channels {
        return Err(ConvolutionError::new(
            crate::convolution::ERR_CHANNEL_MISMATCH,
            format!("Per-channel file count {count} exceeds channel count {channels}"),
        ));
    }
    let read_opt_path =
        |ptr: *const c_char| -> Result<Option<std::path::PathBuf>, ConvolutionError> {
            if ptr.is_null() {
                return Ok(None);
            }
            let s = unsafe { CStr::from_ptr(ptr) }
                .to_str()
                .map_err(|_| ConvolutionError::new(ERR_INVALID_ARG, "Non-UTF-8 WAV path"))?;
            if s.is_empty() {
                Ok(None)
            } else {
                Ok(Some(std::path::PathBuf::from(s)))
            }
        };
    let global_path = read_opt_path(cfg.global_file)?;
    let mut channel_paths: Vec<Option<std::path::PathBuf>> = Vec::with_capacity(count);
    if count > 0 {
        if cfg.channel_files.is_null() {
            return Err(ConvolutionError::new(
                ERR_INVALID_ARG,
                "Null channel_files array with non-zero channel_file_count",
            ));
        }
        let ptrs = unsafe { slice::from_raw_parts(cfg.channel_files, count) };
        for &ptr in ptrs {
            channel_paths.push(read_opt_path(ptr)?);
        }
    }
    let has_any_file = global_path.is_some() || channel_paths.iter().any(|p| p.is_some());
    if cfg.enabled == 0 && !has_any_file {
        return Ok(None);
    }
    if cfg.enabled != 0 && !has_any_file {
        return Ok(None);
    }
    let ch_refs: Vec<Option<&std::path::Path>> =
        channel_paths.iter().map(|p| p.as_deref()).collect();
    let bank = ConvolverBank::from_files(
        channels,
        cfg.enabled != 0,
        cfg.gain_db,
        global_path.as_deref(),
        &ch_refs,
    )?;
    Ok(Some(Box::new(bank)))
}

/// Control caller only: validates and loads WAV impulse responses on the control thread
/// and installs or live-updates the partitioned FFT convolver bank on the output pipeline.
/// Returns 0 on success or an actionable negative error code (see `convolution::ERR_*`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_set_output_convolution(
    p: *mut c_void,
    config: *const NativeConvolutionConfig,
    out_max_taps: *mut u32,
) -> i32 {
    if p.is_null() || config.is_null() {
        return crate::convolution::ERR_INVALID_ARG;
    }
    let p = unsafe { &*(p as *const Pipeline) };
    if p.notebook_post {
        return crate::convolution::ERR_INVALID_ARG;
    }
    let bank = match unsafe { build_convolution_bank(config, p.layout.channels) } {
        Ok(bank) => bank,
        Err(e) => return e.code,
    };
    let max_taps = bank.as_ref().map_or(0, |b| b.max_taps() as u32);
    let _update = p.output_updates.lock().unwrap_or_else(|e| e.into_inner());
    // Prefer direct attachment before writer thread takes `pool_sink`; otherwise hand off wait-free.
    {
        let mut pool = p.pool_sink.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sink) = pool.as_mut()
            && let Some(processor) = sink.native.as_mut()
        {
            if let Err(e) = processor.set_convolution(bank) {
                return e.code;
            }
            if !out_max_taps.is_null() {
                unsafe { *out_max_taps = max_taps };
            }
            return 0;
        }
    }
    let live_conv = p
        .live_conv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .cloned();
    let Some(live_conv) = live_conv else {
        return crate::convolution::ERR_INVALID_ARG;
    };
    if let Err(e) = live_conv.publish(bank) {
        return e.code;
    }
    if !out_max_taps.is_null() {
        unsafe { *out_max_taps = max_taps };
    }
    0
}

/// Diagnostic/control API: loads and attaches a multichannel FIR convolver bank to a
/// standalone `nsp_output_dsp_create` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_output_dsp_set_convolution(
    handle: *mut c_void,
    config: *const NativeConvolutionConfig,
    out_max_taps: *mut u32,
) -> i32 {
    if handle.is_null() || config.is_null() {
        return crate::convolution::ERR_INVALID_ARG;
    }
    let processor = unsafe { &mut *handle.cast::<crate::output_processing::Processor>() };
    let bank = match unsafe { build_convolution_bank(config, processor.channels()) } {
        Ok(bank) => bank,
        Err(e) => return e.code,
    };
    let max_taps = bank.as_ref().map_or(0, |b| b.max_taps() as u32);
    if let Err(e) = processor.set_convolution(bank) {
        return e.code;
    }
    if !out_max_taps.is_null() {
        unsafe { *out_max_taps = max_taps };
    }
    0
}

/// Control caller only: validates WAV impulse responses and returns `out_max_taps` without
/// attaching to a pipeline.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_convolution_validate(
    config: *const NativeConvolutionConfig,
    channels: u32,
    out_max_taps: *mut u32,
) -> i32 {
    if config.is_null()
        || channels == 0
        || channels as usize > crate::convolution::MAX_CONVOLUTION_CHANNELS
    {
        return crate::convolution::ERR_INVALID_ARG;
    }
    match unsafe { build_convolution_bank(config, channels as usize) } {
        Ok(bank) => {
            if !out_max_taps.is_null() {
                unsafe { *out_max_taps = bank.as_ref().map_or(0, |b| b.max_taps() as u32) };
            }
            0
        }
        Err(e) => e.code,
    }
}

struct ConvolutionSnapshot {
    channels: usize,
    bank: Option<Box<crate::convolution::ConvolverBank>>,
}

struct PreparedConvReload {
    pool_sink: Arc<Mutex<Option<crate::output_pool::Sink>>>,
    live_conv: Arc<crate::convolution::ConvolutionLiveControl>,
    bank: Option<Box<crate::convolution::ConvolverBank>>,
}

/// Optional v4 envelope used only by prepare_output_reload. A plain v3 DSP
/// config remains valid at the same ABI address. No caller pointers are retained.
#[repr(C)]
struct NativeOutputReloadConfig {
    size: u32,
    version: u32,
    dsp: *const crate::output_processing::Config,
    binaural: *const binaural::NativeBinauralConfig,
}
const OUTPUT_RELOAD_VERSION: u32 = 4;
const ERR_INVALID_BINAURAL_CONFIG: i32 = -109;

struct PreparedOutputReload {
    output_updates: Arc<Mutex<()>>,
    live_dsp: Arc<crate::output_processing::LiveControl>,
    dsp_config: crate::output_processing::Config,
    conv: Option<PreparedConvReload>,
    binaural: Option<(
        Arc<binaural::BinauralLiveControl>,
        binaural::BinauralSettings,
    )>,
}

/// Control caller only: reads and validates WAV impulse responses once into an immutable
/// snapshot handle that can prepare multiple output pipelines without re-reading disk files.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_convolution_snapshot_create(
    config: *const NativeConvolutionConfig,
    channels: u32,
    out_max_taps: *mut u32,
    out_snapshot: *mut *mut c_void,
) -> i32 {
    if config.is_null()
        || out_snapshot.is_null()
        || channels == 0
        || channels as usize > crate::convolution::MAX_CONVOLUTION_CHANNELS
    {
        return crate::convolution::ERR_INVALID_ARG;
    }
    let bank = match unsafe { build_convolution_bank(config, channels as usize) } {
        Ok(bank) => bank,
        Err(e) => return e.code,
    };
    let max_taps = bank.as_ref().map_or(0, |b| b.max_taps() as u32);
    let snapshot = Box::new(ConvolutionSnapshot {
        channels: channels as usize,
        bank,
    });
    if !out_max_taps.is_null() {
        unsafe { *out_max_taps = max_taps };
    }
    unsafe { *out_snapshot = Box::into_raw(snapshot).cast() };
    0
}

/// Control caller only: destroys a snapshot created by `nsp_convolution_snapshot_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_convolution_snapshot_destroy(snapshot: *mut c_void) {
    if !snapshot.is_null() {
        unsafe {
            drop(Box::from_raw(snapshot.cast::<ConvolutionSnapshot>()));
        }
    }
}

/// Control caller only. Validate the v3 DSP config or v4 mixed envelope and
/// prepare all resources without publishing to either audio worker.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_prepare_output_reload(
    p: *mut c_void,
    dsp_config: *const crate::output_processing::Config,
    conv_snapshot: *const c_void,
    out_prepared: *mut *mut c_void,
) -> i32 {
    if out_prepared.is_null() || !out_prepared.is_aligned() {
        return crate::convolution::ERR_INVALID_ARG;
    }
    unsafe { *out_prepared = std::ptr::null_mut() };
    catch_unwind(AssertUnwindSafe(|| unsafe {
        prepare_output_reload(p, dsp_config, conv_snapshot, out_prepared)
    }))
    .unwrap_or(crate::convolution::ERR_INVALID_ARG)
}

unsafe fn prepare_output_reload(
    p: *mut c_void,
    dsp_config: *const crate::output_processing::Config,
    conv_snapshot: *const c_void,
    out_prepared: *mut *mut c_void,
) -> i32 {
    if p.is_null() || !p.cast::<Pipeline>().is_aligned() || dsp_config.is_null() {
        return crate::convolution::ERR_INVALID_ARG;
    }
    let p = unsafe { &*(p as *const Pipeline) };
    // Read only the common 8-byte prefix before selecting a layout.
    let [size, version] = unsafe { dsp_config.cast::<[u32; 2]>().read_unaligned() };
    let (dsp_config, binaural) = if version == OUTPUT_RELOAD_VERSION {
        if size as usize != std::mem::size_of::<NativeOutputReloadConfig>() {
            return crate::convolution::ERR_INVALID_ARG;
        }
        let request = unsafe {
            dsp_config
                .cast::<NativeOutputReloadConfig>()
                .read_unaligned()
        };
        let Some(live) = p.live_binaural.as_ref() else {
            return ERR_INVALID_BINAURAL_CONFIG;
        };
        let Some(settings) = (unsafe { live.prepare_settings(request.binaural) }) else {
            return ERR_INVALID_BINAURAL_CONFIG;
        };
        (request.dsp, Some((Arc::clone(live), settings)))
    } else {
        (dsp_config, None)
    };
    let cfg = match unsafe { crate::output_processing::read_config_checked(dsp_config) } {
        Ok(cfg) => cfg,
        Err(_) => return crate::convolution::ERR_INVALID_ARG,
    };
    if cfg.channels as usize != p.layout.channels {
        return crate::convolution::ERR_CHANNEL_MISMATCH;
    }
    let Some(live_dsp) = p
        .live_dsp
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .cloned()
    else {
        return -1;
    };
    if live_dsp.validate_update(&cfg).is_err() {
        return crate::convolution::ERR_INVALID_ARG;
    }

    let conv = if !conv_snapshot.is_null() {
        if p.notebook_post || !conv_snapshot.cast::<ConvolutionSnapshot>().is_aligned() {
            return crate::convolution::ERR_INVALID_ARG;
        }
        let snapshot = unsafe { &*(conv_snapshot.cast::<ConvolutionSnapshot>()) };
        if snapshot.channels != p.layout.channels {
            return crate::convolution::ERR_CHANNEL_MISMATCH;
        }
        // Pin the fallback even if the pool is still available here. The
        // writer may take it at any point before commit.
        let Some(live_conv) = p
            .live_conv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .cloned()
        else {
            return crate::convolution::ERR_INVALID_ARG;
        };
        if let Err(e) = live_conv.validate_update(snapshot.bank.as_deref()) {
            return e.code;
        }
        let bank = snapshot.bank.as_ref().map(|b| Box::new(b.clone_fresh()));
        Some(PreparedConvReload {
            pool_sink: Arc::clone(&p.pool_sink),
            live_conv,
            bank,
        })
    } else {
        None
    };

    let prepared = Box::new(PreparedOutputReload {
        output_updates: Arc::clone(&p.output_updates),
        live_dsp,
        dsp_config: cfg,
        conv,
        binaural,
    });
    unsafe { *out_prepared = Box::into_raw(prepared).cast() };
    0
}

/// Control caller only: commits and consumes a prepared reload returned by
/// `nsp_pipeline_prepare_output_reload`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_commit_output_reload(prepared: *mut c_void) -> i32 {
    if prepared.is_null() || !prepared.cast::<PreparedOutputReload>().is_aligned() {
        return crate::convolution::ERR_INVALID_ARG;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let prepared = unsafe { Box::from_raw(prepared.cast::<PreparedOutputReload>()) };
        let _update = prepared
            .output_updates
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // A valid prepared handle has no fallible operations left. Before
        // commit the caller can discard every prepared handle on any error.
        if let Some(conv) = prepared.conv {
            let mut pool = conv.pool_sink.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(sink) = pool.as_mut()
                && let Some(processor) = sink.native.as_mut()
            {
                processor.set_prepared_convolution(conv.bank);
            } else {
                drop(pool);
                conv.live_conv.publish_prepared(conv.bank);
            }
        }
        prepared.live_dsp.publish_prepared(prepared.dsp_config);
        if let Some((live, settings)) = prepared.binaural {
            live.publish_settings(settings);
        }
        0
    }))
    .unwrap_or(crate::convolution::ERR_INVALID_ARG)
}

/// Control caller only: discards a prepared reload without publishing any change.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_discard_output_reload(prepared: *mut c_void) {
    if !prepared.is_null() {
        unsafe {
            drop(Box::from_raw(prepared.cast::<PreparedOutputReload>()));
        }
    }
}

/// Control caller only: validates and pushes a transient speaker test signal
/// command to the running output pool processor without blocking the audio thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_set_test_signal(
    p: *mut c_void,
    config: *const crate::output_processing::TestSignalConfig,
) -> i32 {
    status(|| {
        if p.is_null() || config.is_null() {
            return err("Null test signal configuration");
        }
        let p = unsafe { &*(p as *const Pipeline) };
        let cfg = unsafe { crate::output_processing::read_test_signal_checked(config) }?;
        cfg.validate(p.layout.channels as u32)?;
        let control = p
            .test_signal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .cloned()
            .ok_or_else(|| "Output DSP not configured".to_string())?;
        control.publish(cfg)
    })
}
/// Experimental native network destination; configure before any input submit.
/// Both configurations are copied during this call; no PCM crosses this ABI.
#[cfg(feature = "aoip-output")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_set_aoip_output(
    p: *mut c_void,
    config: *const crate::output_processing::Config,
    network: *const crate::output_pool::aoip::NativeConfig,
) -> i32 {
    status(|| {
        if p.is_null() || config.is_null() || network.is_null() {
            return err("Null AoIP configuration");
        }
        let p = unsafe { &mut *(p as *mut Pipeline) };
        if p.tx.is_none() || p.enqueued.load(Ordering::Acquire) != 0 {
            return err("Configure AoIP before PCM");
        }
        let dsp = unsafe { crate::output_processing::read_config_checked(config) }?;
        p.validate_aoip_layout(dsp.channels)?;
        let legacy = p.sink.lock().unwrap();
        let mut pool = p.pool_sink.lock().unwrap();
        if !matches!(*legacy, OutputBinding::Open) || pool.is_some() {
            return err("Output already configured");
        }
        let network = crate::output_pool::aoip::Config::from_native(unsafe { *network })?;
        if network.prebuffer_frames > p.capacity.saturating_sub(1) * p.n {
            return err("AoIP prebuffer exceeds available native pool capacity");
        }
        let mut processor = crate::output_processing::Processor::new(dsp)?;
        let live = processor.attach_live_control();
        let live_conv = processor.attach_live_convolution();
        let test_signal = processor.attach_test_signal_control();
        let output = crate::output_pool::aoip::Output::start(network, dsp.channels as usize)?;
        p.aoip = Some(output.metrics());
        *p.live_dsp.lock().unwrap() = Some(live);
        *p.live_conv.lock().unwrap() = Some(live_conv);
        *p.test_signal.lock().unwrap() = Some(test_signal);
        *pool = Some(crate::output_pool::Sink {
            lsac_eq: None,
            process: None,
            native: Some(processor),
            destination: crate::output_pool::Destination::Aoip(output),
            context: 0,
        });
        Ok(())
    })
}
#[cfg(feature = "aoip-output")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_set_aoip_route(
    p: *mut c_void,
    config: *const crate::output_processing::Config,
    route: *const c_void,
    source: u32,
) -> i32 {
    status(|| {
        if p.is_null() || config.is_null() {
            return err("Null output route configuration");
        }
        let p = unsafe { &mut *p.cast::<Pipeline>() };
        let dsp = unsafe { crate::output_processing::read_config_checked(config) }?;
        if p.tx.is_none() || p.enqueued.load(Ordering::Acquire) != 0 {
            return err("Bind route before PCM");
        }
        p.validate_aoip_layout(dsp.channels)?;
        let legacy = p.sink.lock().unwrap();
        let mut pool = p.pool_sink.lock().unwrap();
        if !matches!(*legacy, OutputBinding::Open) || pool.is_some() {
            return err("Output already configured");
        }
        let mut processor = crate::output_processing::Processor::new(dsp)?;
        let live = processor.attach_live_control();
        let live_conv = processor.attach_live_convolution();
        let test_signal = processor.attach_test_signal_control();
        let output = unsafe {
            crate::output_pool::aoip::RoutedOutput::attach(
                route,
                source as usize,
                dsp.channels as usize,
                p.capacity.saturating_sub(1) * p.n,
            )
        }?;
        p.aoip = Some(output.metrics());
        *p.live_dsp.lock().unwrap() = Some(live);
        *p.live_conv.lock().unwrap() = Some(live_conv);
        *p.test_signal.lock().unwrap() = Some(test_signal);
        *pool = Some(crate::output_pool::Sink {
            lsac_eq: None,
            process: None,
            native: Some(processor),
            destination: crate::output_pool::Destination::RoutedAoip(output),
            context: 0,
        });
        Ok(())
    })
}
#[cfg(feature = "aoip-output")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_aoip_fault(p: *mut c_void) -> u32 {
    if p.is_null() {
        return u32::MAX;
    }
    let p = unsafe { &*(p as *const Pipeline) };
    p.aoip
        .as_ref()
        .map_or(0, |m| m.fault.load(Ordering::Acquire))
}
#[unsafe(no_mangle)]
/// Control caller only; do not race finish/destroy. Returns -1 if unsupported/failed.
pub unsafe extern "C" fn nsp_pipeline_telemetry_enable(p: *mut c_void, enabled: u32) -> i32 {
    if p.is_null() || enabled > 1 {
        return -1;
    }
    let p = unsafe { &*(p as *const Pipeline) };
    if p.worker.is_none()
        || !(p.telemetry.enable(enabled != 0) && p.object_telemetry.enable(enabled != 0))
    {
        -1
    } else {
        0
    }
}
#[unsafe(no_mangle)]
/// Control caller only. Returns required bytes including NUL; never truncates.
pub unsafe extern "C" fn nsp_pipeline_telemetry_read(
    p: *mut c_void,
    out: *mut u8,
    len: usize,
) -> usize {
    if p.is_null() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let p = unsafe { &*(p as *const Pipeline) };
        let json = p.telemetry.json();
        let needed = json.len() + 1;
        if !out.is_null() && len >= needed {
            let dest = unsafe { slice::from_raw_parts_mut(out, needed) };
            dest[..needed - 1].copy_from_slice(json.as_bytes());
            dest[needed - 1] = 0;
        }
        needed
    }))
    .unwrap_or(0)
}
#[unsafe(no_mangle)]
/// Non-RT caller only, serialized with finish/destroy. No consume on size query.
pub unsafe extern "C" fn nsp_pipeline_tap_read(p: *mut c_void, out: *mut u8, len: usize) -> usize {
    if p.is_null() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let p = unsafe { &*(p as *const Pipeline) };
        let dest = if out.is_null() {
            &mut []
        } else {
            unsafe { slice::from_raw_parts_mut(out, len) }
        };
        p.telemetry.read(dest)
    }))
    .unwrap_or(0)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_object_tap_read(
    p: *mut c_void,
    out: *mut u8,
    len: usize,
) -> usize {
    if p.is_null() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let p = unsafe { &*(p as *const Pipeline) };
        let dest = if out.is_null() {
            &mut []
        } else {
            unsafe { slice::from_raw_parts_mut(out, len) }
        };
        p.object_telemetry.read(dest)
    }))
    .unwrap_or(0)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_create(
    n: u32,
    capacity: u32,
    grouped: u32,
    gain: u32,
    path: *const c_char,
) -> *mut c_void {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    catch_unwind(|| {
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|e| e.to_string())?;
        Pipeline::new(n, capacity as usize, grouped != 0, gain != 0, path)
            .map(|p| Box::into_raw(Box::new(p)) as *mut c_void)
    })
    .ok()
    .and_then(Result::ok)
    .unwrap_or(std::ptr::null_mut())
}
#[unsafe(no_mangle)]
/// ROAR/OLR additive entry. scaled=1 preserves radius with a uniform reference divisor;
/// the legacy create entry retains direction semantics. No physical room model.
pub unsafe extern "C" fn nsp_pipeline_create_with_position_mapping(
    n: u32,
    capacity: u32,
    grouped: u32,
    gain: u32,
    scaled: u32,
    reference: f64,
    path: *const c_char,
) -> *mut c_void {
    if path.is_null() || scaled > 1 || (scaled == 0 && reference != 1.) {
        return std::ptr::null_mut();
    }
    catch_unwind(|| {
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|e| e.to_string())?;
        Pipeline::with_position_mapping(
            n,
            capacity as usize,
            grouped != 0,
            gain != 0,
            scaled != 0,
            reference,
            path,
        )
        .map(|p| Box::into_raw(Box::new(p)) as *mut c_void)
    })
    .ok()
    .and_then(Result::ok)
    .unwrap_or(std::ptr::null_mut())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_create_spatial(
    n: u32,
    capacity: u32,
    dll: *const c_char,
    path: *const c_char,
) -> *mut c_void {
    if dll.is_null() || path.is_null() {
        return std::ptr::null_mut();
    }
    catch_unwind(|| {
        let dll = unsafe { CStr::from_ptr(dll) }
            .to_str()
            .map_err(|e| e.to_string())?;
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|e| e.to_string())?;
        let engine = Backend::Lira(
            crate::spatial_input::Spatial::new(n, dll)?,
            Mapping::default(),
        );
        Pipeline::with_backend(n, capacity as usize, false, 1., path, engine)
            .map(|p| Box::into_raw(Box::new(p)) as *mut c_void)
    })
    .ok()
    .and_then(Result::ok)
    .unwrap_or(std::ptr::null_mut())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_submit(
    p: *mut c_void,
    seq: u64,
    count: u32,
    data: *const u8,
    len: usize,
) -> i32 {
    unsafe { submit_packet(p, 0, seq, count, data, len, 0, 0, false) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_submit_timed(
    p: *mut c_void,
    seq: u64,
    count: u32,
    data: *const u8,
    len: usize,
    capture_ns: u64,
) -> i32 {
    if capture_ns == 0 || capture_ns > qpc_ns() {
        return -1;
    }
    unsafe { submit_packet(p, 0, seq, count, data, len, capture_ns, 0, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_input(p: *mut c_void, lane: u32) -> *mut c_void {
    if p.is_null() || lane as usize >= crate::unified_input::LANES {
        return std::ptr::null_mut();
    }
    let pipeline = unsafe { &*p.cast::<Pipeline>() };
    if !pipeline.unified {
        return std::ptr::null_mut();
    }
    std::ptr::from_ref(&pipeline.inputs[lane as usize])
        .cast_mut()
        .cast()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_submit_input_leased(
    input: *mut c_void,
    seq: u64,
    count: u32,
    data: *const u8,
    len: usize,
    capture_ns: u64,
    source_lease: u64,
) -> i32 {
    let (lease, discontinuity) = unpack_source_lease(source_lease);
    if lease == 0 {
        return -1;
    }
    unsafe {
        submit_input(
            input,
            seq,
            count,
            data,
            len,
            capture_ns,
            lease,
            discontinuity,
        )
    }
}

unsafe fn submit_input(
    input: *mut c_void,
    seq: u64,
    count: u32,
    data: *const u8,
    len: usize,
    capture_ns: u64,
    source_lease: u64,
    discontinuity: bool,
) -> i32 {
    if input.is_null() || (capture_ns != 0 && capture_ns > qpc_ns()) {
        return -1;
    }
    let input = unsafe { &*input.cast::<InputHandle>() };
    unsafe {
        submit_packet(
            input.pipeline as *mut c_void,
            input.lane,
            seq,
            count,
            data,
            len,
            capture_ns,
            source_lease,
            discontinuity,
        )
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_request_primary_lane(p: *mut c_void, lane: i32) -> i32 {
    let request = match lane {
        -1 => crate::unified_input::PRIMARY_DISABLE,
        lane if (0..crate::unified_input::PCM as i32).contains(&lane) => lane as usize,
        _ => return -1,
    };
    let Some(pipeline) = (unsafe { p.cast::<Pipeline>().as_ref() }) else {
        return -1;
    };
    if !pipeline.unified {
        return -1;
    }
    pipeline.primary_request.store(request, Ordering::Release);
    pipeline.render_wake.notify();
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_unified_stats(
    p: *mut c_void,
    output: *mut u8,
    len: usize,
) -> usize {
    if p.is_null() || output.is_null() {
        return 0;
    }
    let pipeline = unsafe { &*p.cast::<Pipeline>() };
    if !pipeline.unified {
        return 0;
    }
    let stats = &pipeline.unified_stats;
    let spatial = std::array::from_fn::<_, { crate::unified_input::PCM }, _>(|i| {
        stats.source_blocks[i].load(Ordering::Relaxed)
    });
    let pcm_by_lane = std::array::from_fn::<_, { crate::unified_input::PCM_LANES }, _>(|i| {
        stats.source_blocks[crate::unified_input::PCM + i].load(Ordering::Relaxed)
    });
    let pcm: u64 = pcm_by_lane.iter().sum();
    let windows = stats
        .spatial_windows
        .each_ref()
        .map(|count| count.load(Ordering::Relaxed));
    let incomplete = stats.spatial_incomplete.load(Ordering::Relaxed);
    let late = stats.spatial_late.load(Ordering::Relaxed);
    let duplicates = stats.spatial_duplicates.load(Ordering::Relaxed);
    let untimed = stats.spatial_untimed.load(Ordering::Relaxed);
    let closures = stats
        .spatial_window_closures
        .each_ref()
        .map(|count| count.load(Ordering::Relaxed));
    let primary_same = stats
        .primary_same
        .each_ref()
        .map(|count| count.load(Ordering::Relaxed));
    let primary_previous = stats
        .primary_previous
        .each_ref()
        .map(|count| count.load(Ordering::Relaxed));
    let primary_dropped = stats
        .primary_dropped
        .each_ref()
        .map(|count| count.load(Ordering::Relaxed));
    let late_input = stats.spatial_over_with_late_input.load(Ordering::Relaxed);
    let pool_max = stats.output_pool_acquire_max_ns.load(Ordering::Relaxed);
    let tap_truncated_records = stats.object_tap_truncated_records.load(Ordering::Relaxed);
    let tap_truncated_blocks = stats.object_tap_truncated_blocks.load(Ordering::Relaxed);
    let wake = pipeline.render_wake.stats();
    let wake_report = format!(
        "{{\"timerMode\":\"{}\",\"highResolutionCreateError\":{},\"standardCreateError\":{},\"timedWaits\":{},\"eventWakes\":{},\"timerWakes\":{},\"fallbackWaits\":{},\"fallbackTimeouts\":{},\"timerArmAttempts\":{},\"timerArmFailures\":{},\"waitFailures\":{},\"notifyFailures\":{},\"lastTimerArmError\":{},\"lastWaitError\":{},\"lastWaitResult\":{},\"lastNotifyError\":{},\"deadlineWakes\":{},\"deadlineOverrunNsTotal\":{},\"deadlineOverrunNsMax\":{}}}",
        wake.timer_mode,
        wake.high_resolution_create_error,
        wake.standard_create_error,
        wake.timed_waits,
        wake.event_wakes,
        wake.timer_wakes,
        wake.fallback_waits,
        wake.fallback_timeouts,
        wake.timer_arm_attempts,
        wake.timer_arm_failures,
        wake.wait_failures,
        wake.notify_failures,
        wake.last_timer_arm_error,
        wake.last_wait_error,
        wake.last_wait_result,
        wake.last_notify_error,
        wake.deadline_wakes,
        wake.deadline_overrun_ns_total,
        wake.deadline_overrun_ns_max,
    );
    let (expansion_drops, prepared_space, prepared_pcm, object_budget_drops) = pipeline
        .expansion
        .as_ref()
        .map_or((0, 8, 8, 0), |expansion| {
            let ready = expansion.ready.load(Ordering::Acquire);
            (
                expansion.skipped.load(Ordering::Relaxed),
                (ready & 0xff).count_ones(),
                (ready >> 8).count_ones(),
                expansion.object_budget_drops.load(Ordering::Relaxed),
            )
        });
    let report = format!(
        "{{\"objectTapTruncatedRecords\":{tap_truncated_records},\"objectTapTruncatedBlocks\":{tap_truncated_blocks},\"expansionDrops\":{expansion_drops},\"objectBudgetDrops\":{object_budget_drops},\"preparedSpatialSlots\":{prepared_space},\"preparedPcmSlots\":{prepared_pcm},\"spatialBlocks\":{spatial:?},\"pcmBlocks\":{pcm},\"pcmBlocksByLane\":{pcm_by_lane:?},\"spatialSealBucketsUs200300400500Over\":{windows:?},\"spatialIncompleteBatches\":{incomplete},\"spatialLateBlocks\":{late},\"spatialDuplicateBlocks\":{duplicates},\"spatialUntimedBlocks\":{untimed},\"spatialWindowClosuresUs200300400500\":{closures:?},\"spatialOver500WithLateInput\":{late_input},\"outputPoolAcquireMaxNs\":{pool_max},\"renderWake\":{wake_report},\"primarySameByLane\":{primary_same:?},\"primaryPreviousByLane\":{primary_previous:?},\"primaryDroppedByLane\":{primary_dropped:?},\"mixedBlocks\":{},\"discardedBlocks\":{},\"queueRejected\":{},\"backpressureDrops\":{},\"rendererFailed\":{},\"pcmUpmixLoaded\":{},\"upmixedPcmBlocks\":{},\"upmixedWithSpatialBlocks\":{},\"pcmUpmixFallbackBlocks\":{},\"pcmUpmixWorker\":{},\"limiter\":{}}}",
        stats.mixed_blocks.load(Ordering::Relaxed),
        stats.discarded.load(Ordering::Relaxed),
        pipeline.dropped.load(Ordering::Relaxed),
        pipeline.backpressure_drops.load(Ordering::Relaxed),
        pipeline.failed.load(Ordering::Relaxed) != 0,
        stats.upmix_loaded,
        stats.upmixed.load(Ordering::Relaxed),
        stats.upmixed_with_spatial.load(Ordering::Relaxed),
        stats.upmix_fallback.load(Ordering::Relaxed),
        if stats.upmix_loaded {
            crate::joint::status()
        } else {
            "null".into()
        },
        crate::limiter_control::status(),
    );
    if report.len() > len {
        return 0;
    }
    unsafe { std::ptr::copy_nonoverlapping(report.as_ptr(), output, report.len()) };
    report.len()
}

unsafe fn submit_packet(
    p: *mut c_void,
    lane: usize,
    seq: u64,
    count: u32,
    data: *const u8,
    len: usize,
    capture_ns: u64,
    source_lease: u64,
    discontinuity: bool,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if p.is_null() || data.is_null() {
            return -1;
        }
        let p = unsafe { &*(p as *const Pipeline) };
        if count == 0
            || count as usize
                > if lane < crate::unified_input::PCM {
                    SLOTS
                } else {
                    PCM_CHANNELS
                }
            || len != count as usize * (32 + p.n * 4)
            || p.failed.load(Ordering::Acquire) != 0
        {
            return -1;
        }
        let data = unsafe { slice::from_raw_parts(data, len) };
        if p.live_binaural.is_some()
            && !scene_ingest::valid_binaural_packet(data, count as usize, p.n, p.unified)
        {
            return -1;
        }
        if p.expansion.as_ref().is_some_and(|e| !e.admits(lane)) {
            return 0;
        }
        let mut owned = match p.free.try_pop() {
            Ok(buf) => buf,
            Err(TryPopError::Empty) => {
                p.dropped.fetch_add(1, Ordering::Relaxed);
                p.backpressure_drops.fetch_add(1, Ordering::Relaxed);
                return -2;
            }
            Err(TryPopError::Closed) => return -1,
        };
        owned.extend_from_slice(data);
        let packet = Packet {
            lane,
            seq,
            count: count as usize,
            data: owned,
            received: Instant::now(),
            capture_ns,
            source_lease,
            discontinuity,
            upmix_ticket: None,
            upmix_eligible: false,
        };
        if lane == crate::unified_input::PCM
            && let Some(trace) = p.trace.get()
        {
            trace.mark(TraceEvent::PcmSubmit, seq, capture_ns, 0);
        }
        let Some(tx) = p.tx.as_ref() else {
            let mut pkt = packet;
            pkt.data.clear();
            let _ = p.free.try_push(pkt.data);
            return -1;
        };
        match tx.try_push(packet) {
            Ok(()) => {
                p.enqueued.fetch_add(1, Ordering::Relaxed);
                p.render_wake.notify();
                0
            }
            Err(TryPushError::Full(mut pkt)) => {
                pkt.data.clear();
                let _ = p.free.try_push(pkt.data);
                p.dropped.fetch_add(1, Ordering::Relaxed);
                p.backpressure_drops.fetch_add(1, Ordering::Relaxed);
                -2
            }
            Err(TryPushError::Closed(mut pkt)) => {
                pkt.data.clear();
                let _ = p.free.try_push(pkt.data);
                p.dropped.fetch_add(1, Ordering::Relaxed);
                -1
            }
        }
    }))
    .unwrap_or(-1000)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_finish(p: *mut c_void, out: *mut u8, len: usize) -> usize {
    if p.is_null() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let p = unsafe { &mut *(p as *mut Pipeline) };
        if p.worker.is_some() {
            p.finish();
        }
        let needed = p.report.len() + 1;
        if !out.is_null() && len >= needed {
            let dest = unsafe { slice::from_raw_parts_mut(out, len) };
            dest[..needed - 1].copy_from_slice(p.report.as_bytes());
            dest[needed - 1] = 0;
        }
        needed
    }))
    .unwrap_or(0)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_destroy(p: *mut c_void) {
    if !p.is_null() {
        let mut p = unsafe { Box::from_raw(p as *mut Pipeline) };
        if p.worker.is_some() {
            p.finish();
        }
    }
}

/// Additive layout-aware creation. Legacy exports retain exactly 7.1.4.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_create_layout(
    n: u32,
    capacity: u32,
    code: u32,
    scaled: u32,
    reference: f64,
    dll: *const c_char,
    path: *const c_char,
) -> *mut c_void {
    if path.is_null() || scaled > 1 || (scaled == 0 && reference != 1.) {
        return std::ptr::null_mut();
    }
    catch_unwind(|| -> Result<*mut c_void, String> {
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|e| e.to_string())?;
        let engine = if dll.is_null() {
            Backend::Roar(RoarMode::Olr(Engine::new_layout(
                n,
                48000,
                false,
                false,
                scaled != 0,
                reference,
                code,
            )?))
        } else {
            let dll = unsafe { CStr::from_ptr(dll) }
                .to_str()
                .map_err(|e| e.to_string())?;
            Backend::Lira(
                crate::spatial_input::Spatial::new_layout(n, dll, code)?,
                Mapping::default(),
            )
        };
        Pipeline::with_backend(n, capacity as usize, scaled != 0, reference, path, engine)
            .map(|p| Box::into_raw(Box::new(p)).cast())
    })
    .ok()
    .and_then(Result::ok)
    .unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
/// Live host entry: no recording by default; explicit recording is best effort.
pub unsafe extern "C" fn nsp_pipeline_create_live(
    n: u32,
    capacity: u32,
    code: u32,
    scaled: u32,
    reference: f64,
    dll: *const c_char,
    path: *const c_char,
    record: u32,
) -> *mut c_void {
    if path.is_null() || record > 1 || scaled > 1 || (scaled == 0 && reference != 1.) {
        return std::ptr::null_mut();
    }
    catch_unwind(|| -> Result<*mut c_void, String> {
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|e| e.to_string())?;
        let engine = if dll.is_null() {
            Backend::Roar(RoarMode::Olr(Engine::new_layout(
                n,
                48000,
                false,
                false,
                scaled != 0,
                reference,
                code,
            )?))
        } else {
            let dll = unsafe { CStr::from_ptr(dll) }
                .to_str()
                .map_err(|e| e.to_string())?;
            Backend::Lira(
                crate::spatial_input::Spatial::new_layout(n, dll, code)?,
                Mapping::default(),
            )
        };
        Pipeline::with_recording(
            n,
            capacity as usize,
            scaled != 0,
            reference,
            path,
            engine,
            record != 0,
            false,
        )
        .map(|p| Box::into_raw(Box::new(p)).cast())
    })
    .ok()
    .and_then(Result::ok)
    .unwrap_or(std::ptr::null_mut())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_progress(p: *mut c_void) -> u64 {
    if p.is_null() {
        return 0;
    }
    unsafe { &*(p as *const Pipeline) }
        .progress
        .render_bytes
        .load(Ordering::Acquire)
}

fn lsac_backend(
    core: Backend,
    filters: &str,
    n: usize,
    bass: bool,
    amount: f64,
    highpass: f64,
) -> Result<Backend, String> {
    let stage = nsp_lsac_adapter::Stage::new(filters, n, bass, amount, highpass)?;
    Ok(Backend::Lsac(
        Box::new(core),
        stage,
        vec![0.; n * 12],
        vec![0.; n * 12],
        StageLaneState::default(),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_create_lsac_live(
    n: u32,
    capacity: u32,
    scaled: u32,
    reference: f64,
    renderer: *const c_char,
    filters: *const c_char,
    path: *const c_char,
    record: u32,
    bass: u32,
    amount: f64,
    highpass: f64,
) -> *mut c_void {
    if filters.is_null()
        || path.is_null()
        || record > 1
        || bass > 1
        || scaled > 1
        || (renderer.is_null() && scaled == 0 && reference != 1.)
    {
        return std::ptr::null_mut();
    }
    catch_unwind(|| -> Result<*mut c_void, String> {
        let text = |ptr| {
            unsafe { CStr::from_ptr(ptr) }
                .to_str()
                .map_err(|e| e.to_string())
        };
        let core = if renderer.is_null() {
            Backend::Roar(RoarMode::Olr(Engine::new_layout(
                n,
                48000,
                false,
                false,
                scaled != 0,
                reference,
                714,
            )?))
        } else {
            Backend::Lira(
                crate::spatial_input::Spatial::new_layout(n, text(renderer)?, 714)?,
                Mapping::default(),
            )
        };
        let backend = lsac_backend(
            core,
            text(filters)?,
            n as usize,
            bass != 0,
            amount,
            highpass,
        )?;
        Pipeline::with_recording(
            n,
            capacity as usize,
            scaled != 0,
            reference,
            text(path)?,
            backend,
            record != 0,
            false,
        )
        .map(|p| Box::into_raw(Box::new(p)).cast())
    })
    .ok()
    .and_then(|r| {
        r.map_err(|e| eprintln!("LSAC pipeline initialization failed: {e}"))
            .ok()
    })
    .unwrap_or(std::ptr::null_mut())
}

#[repr(C)]
pub struct UnifiedUpmix {
    dll: *const c_char,
    cpu_fallback: *const c_char,
    model: *const c_char,
    freesurround: *const c_char,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_create_unified_v2(
    capacity: u32,
    scaled: u32,
    reference: f64,
    filters: *const c_char,
    path: *const c_char,
    record: u32,
    bass: u32,
    amount: f64,
    highpass: f64,
    code: u32,
    upmix: *const UnifiedUpmix,
) -> *mut c_void {
    unsafe {
        create_unified(
            capacity,
            scaled,
            reference,
            filters,
            path,
            record,
            bass,
            amount,
            highpass,
            code,
            upmix.as_ref(),
            false,
        )
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_create_unified_v3(
    capacity: u32,
    scaled: u32,
    reference: f64,
    filters: *const c_char,
    path: *const c_char,
    record: u32,
    bass: u32,
    amount: f64,
    highpass: f64,
    code: u32,
    upmix: *const UnifiedUpmix,
    spatial_profile: u32,
) -> *mut c_void {
    if spatial_profile > 1 {
        return std::ptr::null_mut();
    }
    unsafe {
        create_unified(
            capacity,
            scaled,
            reference,
            filters,
            path,
            record,
            bass,
            amount,
            highpass,
            code,
            upmix.as_ref(),
            spatial_profile == 1,
        )
    }
}

unsafe fn open_joint(upmix: Option<&UnifiedUpmix>) -> Result<Option<crate::joint::Joint>, String> {
    let text = |ptr| {
        unsafe { CStr::from_ptr(ptr) }
            .to_str()
            .map_err(|e| e.to_string())
    };
    let joint = if let Some(cfg) = upmix {
        if cfg.dll.is_null() || cfg.model.is_null() || cfg.freesurround.is_null() {
            return err("Incomplete Joint configuration");
        }
        let fallback = if cfg.cpu_fallback.is_null() {
            None
        } else {
            Some(text(cfg.cpu_fallback)?)
        };
        Some(crate::joint::Joint::open_unified(
            text(cfg.dll)?,
            fallback,
            text(cfg.model)?,
            text(cfg.freesurround)?,
        )?)
    } else {
        None
    };
    Ok(joint)
}
unsafe fn create_unified(
    capacity: u32,
    scaled: u32,
    reference: f64,
    filters: *const c_char,
    path: *const c_char,
    record: u32,
    bass: u32,
    amount: f64,
    highpass: f64,
    code: u32,
    upmix: Option<&UnifiedUpmix>,
    compact: bool,
) -> *mut c_void {
    if path.is_null() || record > 1 || bass > 1 || scaled > 1 || (scaled == 0 && reference != 1.) {
        return std::ptr::null_mut();
    }
    catch_unwind(|| -> Result<*mut c_void, String> {
        let text = |ptr| {
            unsafe { CStr::from_ptr(ptr) }
                .to_str()
                .map_err(|e| e.to_string())
        };
        let path = text(path)?;
        if (!filters.is_null() || upmix.is_some()) && code != 714 {
            return err("LSAC adaptation and Joint upmix require a 7.1.4 bus");
        }
        let mut engine = Engine::new_layout_with_storage(
            480,
            48000,
            false,
            false,
            scaled != 0,
            reference,
            code,
            !compact,
        )?;
        let expansion = if compact {
            let (expansion, prepared) = Expansion::new(480);
            engine.enable_compact(prepared, expansion.object_budget_drops.clone())?;
            Some(expansion)
        } else {
            engine.enable_unified();
            None
        };
        let mut backend = Backend::Roar(RoarMode::Olr(engine));
        if !filters.is_null() {
            backend = lsac_backend(backend, text(filters)?, 480, bass != 0, amount, highpass)?;
        }
        let joint = unsafe { open_joint(upmix) }?;
        let mut pipeline = Box::new(Pipeline::with_ingress(
            480,
            capacity as usize,
            scaled != 0,
            reference,
            path,
            backend,
            record != 0,
            false,
            true,
            joint,
        )?);
        pipeline.expansion = expansion;
        let address = std::ptr::from_ref(pipeline.as_ref()) as usize;
        for input in &mut pipeline.inputs {
            input.pipeline = address;
        }
        Ok(Box::into_raw(pipeline).cast())
    })
    .ok()
    .and_then(|r| {
        r.map_err(|e| eprintln!("Unified pipeline initialization failed: {e}"))
            .ok()
    })
    .unwrap_or(std::ptr::null_mut())
}

#[cfg(test)]
mod source_lease_tests {
    use super::*;

    fn object(flags: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        for field in [9, 480, 1, flags] {
            bytes.extend(field.to_le_bytes());
        }
        for field in [0.0f32, 0.0, -1.0, 1.0] {
            bytes.extend(field.to_le_bytes());
        }
        bytes.resize(32 + 480 * 4, 0);
        bytes
    }

    #[test]
    fn full_compact_input_reports_object_tap_truncation() {
        let mut engine =
            Engine::new_layout_with_storage(480, 48000, false, false, false, 1.0, 714, false)
                .unwrap();
        let (_, prepared) = mpsc::channel();
        engine
            .enable_compact(prepared, Arc::new(AtomicU64::new(0)))
            .unwrap();
        let storage = &mut engine.ingest.compact.as_mut().unwrap().0;
        for lane in 4..8 {
            for kind in [LaneKind::Bed, LaneKind::Pcm] {
                assert!(
                    storage
                        .install_lane(PreparedLane::new(kind, lane, 480).unwrap())
                        .is_ok()
                );
            }
        }
        let payloads: Vec<_> = (0..crate::unified_input::LANES)
            .map(|lane| {
                let mut types = BED_TYPES.to_vec();
                if lane == 0 {
                    types.extend([1; COMPACT_OBJECTS]);
                }
                let count = types.len();
                let mut bytes = Vec::new();
                for (ident, typ) in types.into_iter().enumerate() {
                    for value in [ident as u32, 480, typ, 4] {
                        bytes.extend(value.to_le_bytes());
                    }
                    for value in [0.0f32, 0., -1., 1.] {
                        bytes.extend(value.to_le_bytes());
                    }
                }
                bytes.resize(count * (32 + 480 * 4), 0);
                (count, bytes)
            })
            .collect();
        let sources: Vec<_> = payloads
            .iter()
            .enumerate()
            .map(|(lane, (count, data))| (lane, *count, data.as_slice(), 1))
            .collect();
        let control = telemetry::Control::objects(true);
        assert!(control.enable(true));
        let mut producer = control.producer();
        engine
            .process_sources(0, &sources, Some(&mut producer), true, None)
            .unwrap();
        assert_eq!(engine.ingest.object_tap_truncated_records, 96);
        assert_eq!(engine.ingest.object_tap_truncated_blocks, 1);
        let mut wire = vec![0; telemetry::OBJECT_SIZE];
        assert_eq!(control.read(&mut wire), telemetry::OBJECT_SIZE);
        assert_eq!(u16::from_le_bytes(wire[6..8].try_into().unwrap()), 160);
    }

    #[test]
    fn compact_budget_rejects_a_new_object_before_displacing_live_objects() {
        let mut engine =
            Engine::new_layout_with_storage(480, 48000, false, false, false, 1.0, 714, false)
                .unwrap();
        let (_expansion, prepared) = Expansion::new(480);
        let drops = Arc::new(AtomicU64::new(0));
        engine.enable_compact(prepared, drops.clone()).unwrap();
        let one = object(4);
        let mut full = Vec::new();
        for ident in 0..COMPACT_OBJECTS {
            full.extend_from_slice(&(ident as u32).to_le_bytes());
            full.extend_from_slice(&one[4..32]);
        }
        full.resize(COMPACT_OBJECTS * one.len(), 0);
        // Reproduce two concurrent sources crossing the old shared limit.
        let mut other = Vec::new();
        for ident in 0..15u32 {
            other.extend_from_slice(&ident.to_le_bytes());
            other.extend_from_slice(&one[4..32]);
        }
        other.resize(15 * one.len(), 0);
        let mut main = full[..32 * 32].to_vec();
        main.resize(32 * one.len(), 0);
        engine
            .process_sources(
                0,
                &[(0, 15, &other, 1), (1, 32, &main, 1)],
                None,
                true,
                None,
            )
            .unwrap();
        assert_eq!(
            engine.olr.active[..COMPACT_OBJECTS]
                .iter()
                .filter(|&&generation| generation != 0)
                .count(),
            47
        );
        assert_eq!(drops.load(Ordering::Relaxed), 0);

        let mut engine =
            Engine::new_layout_with_storage(480, 48000, false, false, false, 1.0, 714, false)
                .unwrap();
        let (_expansion, prepared) = Expansion::new(480);
        engine.enable_compact(prepared, drops.clone()).unwrap();
        engine
            .process_sources(1, &[(1, COMPACT_OBJECTS, &full, 1)], None, true, None)
            .unwrap();
        engine
            .process_sources(
                2,
                &[(0, 1, &one, 1), (1, COMPACT_OBJECTS, &full, 1)],
                None,
                true,
                None,
            )
            .unwrap();
        assert!(
            engine.olr.active[..COMPACT_OBJECTS]
                .iter()
                .all(|&generation| generation == 1)
        );
        assert_eq!(drops.load(Ordering::Relaxed), 1);

        // Leave one capture cycle empty, then continue with no new position flag.
        engine.process_sources(3, &[], None, true, None).unwrap();
        assert!(
            engine.olr.active[..COMPACT_OBJECTS]
                .iter()
                .all(|&generation| generation == 1)
        );
        for prop in full[..32 * COMPACT_OBJECTS].chunks_exact_mut(32) {
            prop[12..16].copy_from_slice(&0u32.to_le_bytes());
        }
        engine
            .process_sources(4, &[(1, COMPACT_OBJECTS, &full, 1)], None, true, None)
            .unwrap();
        assert!(
            engine.olr.active[..COMPACT_OBJECTS]
                .iter()
                .all(|&generation| generation == 1)
        );
    }

    #[test]
    fn source_replacement_clears_only_its_object_position_and_keeps_generations_monotonic() {
        let mut engine = Engine::new(480, 48000, false, false, false, 1.0).unwrap();
        engine.enable_unified();
        let positioned = object(4);
        let unpositioned = object(0);
        engine
            .process_sources(
                0,
                &[(0, 1, &positioned, 1), (1, 1, &positioned, 1)],
                None,
                true,
                None,
            )
            .unwrap();
        assert_eq!(engine.olr.active[0], 1);
        assert_eq!(engine.olr.active[SLOTS], 1);

        engine
            .process_sources(
                1,
                &[(0, 1, &unpositioned, 2), (1, 1, &unpositioned, 1)],
                None,
                true,
                None,
            )
            .unwrap();
        assert_eq!(engine.ingest.states[0].generation, 2);
        assert!(engine.ingest.states[0].position.is_none());
        assert_eq!(engine.olr.active[0], 0);
        assert_eq!(engine.olr.active[SLOTS], 1);
        assert_eq!(engine.ingest.states[SLOTS].position, Some([0., 0., -1.]));

        engine
            .process_sources(
                2,
                &[
                    (0, 1, &positioned, 1),
                    (0, 1, &positioned, 2),
                    (1, 1, &unpositioned, 1),
                ],
                None,
                true,
                None,
            )
            .unwrap();
        assert_eq!(engine.olr.active[0], 2);
        assert_eq!(engine.olr.active[SLOTS], 1);
    }

    #[test]
    fn non_compact_pcm_lanes_render_without_compact_source_indexing() {
        let mut engine = Engine::new(480, 48000, false, false, false, 1.0).unwrap();
        engine.enable_unified();
        let make_pcm_bed = |typ: u32, sample: f32| {
            let mut bytes = Vec::with_capacity(32 + 480 * 4);
            for field in [0u32, 480, typ, 0] {
                bytes.extend(field.to_le_bytes());
            }
            for field in [0.0f32, 0.0, 0.0, 1.0] {
                bytes.extend(field.to_le_bytes());
            }
            for _ in 0..480 {
                bytes.extend(sample.to_le_bytes());
            }
            bytes
        };
        let lane_8 = crate::unified_input::PCM;
        let lane_15 = crate::unified_input::LANES - 1;
        assert_eq!(lane_8, 8);
        assert_eq!(lane_15, 15);
        let pcm_fl = make_pcm_bed(BED_TYPES[0], 0.25);
        let pcm_fr = make_pcm_bed(BED_TYPES[1], 0.5);
        let output = engine
            .process_sources(
                0,
                &[(lane_8, 1, &pcm_fl, 1), (lane_15, 1, &pcm_fr, 1)],
                None,
                true,
                None,
            )
            .unwrap();
        assert_eq!(output.len(), 480 * 12);
        assert!(output.iter().all(|s| s.is_finite()));
        assert!(output[..480].iter().all(|&s| (s - 0.25).abs() < 1e-6));
        assert!(output[480..960].iter().all(|&s| (s - 0.5).abs() < 1e-6));
        assert!(output[960..].iter().all(|&s| s == 0.0));
        assert_eq!(engine.ingest.source_leases[lane_8], 1);
        assert_eq!(engine.ingest.source_leases[lane_15], 1);
    }

    fn make_bed_packet(sample: f32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(32 + 480 * 4);
        for field in [1u32, 480, BED_TYPES[0], 0] {
            bytes.extend(field.to_le_bytes());
        }
        for field in [0.0f32, 0.0, 0.0, 1.0] {
            bytes.extend(field.to_le_bytes());
        }
        for _ in 0..480 {
            bytes.extend(sample.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn process_source_block_resyncs_across_single_sequence_gap_with_bounded_concealment() {
        let mut engine = Engine::new(480, 48000, false, false, false, 1.0).unwrap();
        let pkt = make_bed_packet(0.5);

        for seq in (0u64..10).chain(11u64..=30) {
            let output = engine
                .process_sources(seq, &[(0, 1, &pkt, 0)], None, false, None)
                .unwrap_or_else(|e| panic!("seq {seq} should recover cleanly: {e}"));
            assert_eq!(output.len(), 480 * 12);
            assert!(output.iter().all(|s| s.is_finite()));
            if seq == 11 {
                // Fade-in starts at 0.0 and reaches full amplitude within 64 samples (1.33 ms <= 20 ms).
                assert_eq!(output[0], 0.0);
                assert!((output[64] - 0.5).abs() < 1e-6);
            } else {
                assert!((output[0] - 0.5).abs() < 1e-6);
                assert!((output[479] - 0.5).abs() < 1e-6);
            }
        }
        assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 1);
        assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn writer_timing_preserves_threshold_order_and_bounded_storage() {
        let mut stats = WriterStats::new();
        let backing = stats.tails.as_ptr();
        let sample = |sequence, write_ns| HandoffTail {
            sequence,
            capture_ns: 100,
            render_ns: 200,
            write_ns,
        };
        stats.record_handoff(sample(0, 99));
        stats.record_handoff(sample(1, 5_000_099));
        assert!(stats.tails.is_empty());
        for i in 0..259 {
            stats.record_handoff(sample(i + 2, 5_000_100 + i));
        }
        assert_eq!(stats.capture_write.count, 261);
        assert_eq!(stats.capture_write.over5, 259);
        assert_eq!(stats.tails.len(), 256);
        assert_eq!(stats.tails.as_ptr(), backing);
        assert_eq!(stats.overflow, 3);
        let mut report = String::new();
        stats.append_timing(&mut report, &Timing::new());
        assert_eq!(report.matches("\"writeQpcNs\":").count(), 256);
        assert!(report.contains(
            r#""tails":[{"sequence":2,"captureQpcNs":100,"renderQpcNs":200,"writeQpcNs":5000100},{"sequence":3,"#
        ));
        assert!(report.contains(
            r#"{"sequence":257,"captureQpcNs":100,"renderQpcNs":200,"writeQpcNs":5000355}],"tailOverflow":3,"scope":"#
        ));
    }

    #[test]
    fn writer_claims_output_on_first_packet_or_eof_and_reuses_it() {
        use std::time::Duration;
        type Ack = SyncSender<(u64, u32, u32)>;

        unsafe extern "C" fn capture(
            ctx: *mut c_void,
            first: u64,
            _: *const f32,
            frames: u32,
            channels: u32,
        ) -> i32 {
            let ack = unsafe { &*ctx.cast::<Ack>() };
            if ack.try_send((first, frames, channels)).is_ok() {
                0
            } else {
                -1
            }
        }
        unsafe extern "C" fn process(
            ctx: *mut c_void,
            op: u32,
            _: *mut f32,
            _: u32,
            channels: u32,
            frames: *mut u32,
        ) -> i32 {
            if op != 0 {
                unsafe { *frames = 0 };
                return unsafe { capture(ctx, u64::MAX, std::ptr::null(), 0, channels) };
            }
            0
        }
        unsafe extern "C" fn publish(
            ctx: *mut c_void,
            first: u64,
            pcm: *const f32,
            frames: u32,
            channels: u32,
            _: u32,
            token: *mut c_void,
            release: crate::output_pool::Release,
        ) -> i32 {
            let rc = unsafe { capture(ctx, first, pcm, frames, channels) };
            if rc == 0 {
                unsafe { release(token) };
            }
            rc
        }

        let data = make_bed_packet(0.25);
        for (pool, empty) in [(false, false), (true, false), (true, true)] {
            let (tx, rx) = mpsc::sync_channel::<(u64, u32, u32)>(2);
            let ctx = std::ptr::from_ref(&tx).cast_mut().cast();
            let p = unsafe {
                nsp_pipeline_create_live(480, 4, 714, 0, 1., std::ptr::null(), c"".as_ptr(), 0)
            };
            assert!(!p.is_null());
            let mut pipeline = unsafe { Box::from_raw(p.cast::<Pipeline>()) };
            let p = std::ptr::from_mut(pipeline.as_mut()).cast();
            let bind = || unsafe { nsp_pipeline_set_output_sink(p, Some(capture), ctx) };
            let configured = if pool {
                unsafe { nsp_pipeline_set_pool_output(p, Some(process), Some(publish), ctx) }
            } else {
                bind()
            };
            let duplicate = bind();
            if empty {
                // A configured pool must still receive its drain request when
                // the renderer closes without sending a single packet.
                pipeline.finish();
                assert_eq!(configured, 0);
                assert_ne!(duplicate, 0);
                assert_eq!(rx.try_recv(), Ok((u64::MAX, 0, 12)));
                assert!(pipeline.report.contains(r#""error":null"#));
                continue;
            }
            let capture_ns = qpc_ns() - 10_000_000;
            let submitted = unsafe {
                nsp_pipeline_submit_timed(p, 41, 1, data.as_ptr(), data.len(), capture_ns)
            };
            let first = rx.recv_timeout(Duration::from_secs(5));
            // Hold both setup locks across the next packet. A per-packet
            // lock would prevent the second acknowledgement until timeout.
            let (claimed, next, second) = {
                let binding = pipeline.sink.lock().unwrap();
                let _pool = pipeline.pool_sink.lock().unwrap();
                let next = unsafe { nsp_pipeline_submit(p, 42, 1, data.as_ptr(), data.len()) };
                (
                    matches!(*binding, OutputBinding::Claimed),
                    next,
                    rx.recv_timeout(Duration::from_secs(5)),
                )
            };
            let late = bind();
            pipeline.finish();
            assert_eq!((configured, submitted, next), (0, 0, 0));
            // Legacy output and external pool callbacks do not own native DSP.
            assert!(pipeline.progress.read().is_none());
            assert!(claimed && duplicate != 0 && late != 0);
            assert_eq!(first, Ok((0, 480, 12)));
            assert_eq!(second, Ok((480, 480, 12)));
            if pool {
                assert_eq!(rx.try_recv(), Ok((u64::MAX, 0, 12)));
            }
            assert!(
                pipeline.report.contains(r#""passed":true"#),
                "{}",
                pipeline.report
            );
            assert!(pipeline.report.contains(&format!(
                r#""tails":[{{"sequence":41,"captureQpcNs":{capture_ns},"renderQpcNs":"#
            )));
            assert!(pipeline.report.contains(r#"}],"tailOverflow":0,"scope":"#));
            assert_eq!(pipeline.report.matches("\"writeQpcNs\":").count(), 1);
        }
    }

    #[test]
    fn writer_without_sink_keeps_untimed_packets_out_of_the_timing_report() {
        let p = unsafe {
            nsp_pipeline_create_live(480, 4, 714, 0, 1., std::ptr::null(), c"".as_ptr(), 0)
        };
        assert!(!p.is_null());
        let mut pipeline = unsafe { Box::from_raw(p.cast::<Pipeline>()) };
        let p = std::ptr::from_mut(pipeline.as_mut()).cast();
        let packet = make_bed_packet(0.25);
        assert_eq!(
            unsafe { nsp_pipeline_submit(p, 0, 1, packet.as_ptr(), packet.len()) },
            0
        );
        pipeline.finish();
        assert!(pipeline.progress.read().is_none());
        assert!(matches!(
            *pipeline.sink.lock().unwrap(),
            OutputBinding::Claimed
        ));
        assert!(
            pipeline.report.contains(r#""passed":true"#),
            "{}",
            pipeline.report
        );
        assert!(pipeline.report.contains(r#""tails":[],"tailOverflow":0"#));
        assert!(pipeline.report.contains(
            r#""requested":false,"registered":false,"prioritySet":false,"reverted":false},"fullTiming":"#
        ));
        assert!(
            pipeline
                .report
                .contains(r#"device completion"},"telemetry":"#)
        );
    }

    #[test]
    fn t9_unified_worker_returns_ingress_storage_to_the_joining_thread() {
        let mut engine = Engine::new(480, 48000, false, false, false, 1.0).unwrap();
        engine.enable_unified();
        let mut pipeline = Pipeline::with_ingress(
            480,
            4,
            false,
            1.0,
            "unused",
            Backend::Roar(RoarMode::Olr(engine)),
            false,
            false,
            true,
            Some(crate::joint::Joint::mock_for_test()),
        )
        .unwrap();
        // Inspect the handoff at the join boundary, before finish serializes
        // the report and drops these resources. No input or device is needed.
        if let Some(tx) = pipeline.tx.take() {
            tx.close();
        }
        pipeline.render_wake.notify();
        let result = pipeline.worker.take().unwrap().join().unwrap();
        let retired = result.retired_ingress.unwrap();
        assert_eq!(retired.discarded, 0);
        drop(retired);
    }

    #[test]
    fn unified_stats_exposes_timer_arming_on_an_idle_standalone_pipeline() {
        let mut engine = Engine::new(480, 48000, false, false, false, 1.0).unwrap();
        engine.enable_unified();
        let mut pipeline = Pipeline::with_ingress(
            480,
            4,
            false,
            1.0,
            "unused",
            Backend::Roar(RoarMode::Olr(engine)),
            false,
            false,
            true,
            None,
        )
        .unwrap();
        let ptr = std::ptr::from_mut(&mut pipeline).cast::<c_void>();
        // Match the scheduler's unifiedStats buffer contract.
        let mut bytes = vec![0; 4096];
        let n = unsafe { nsp_pipeline_unified_stats(ptr, bytes.as_mut_ptr(), bytes.len()) };
        pipeline.finish();
        assert!(n > 0);
        let report = std::str::from_utf8(&bytes[..n]).unwrap();
        assert!(report.contains(r#""renderWake":{"timerMode":"#));
        assert!(report.contains(r#""timerArmAttempts":0,"timerArmFailures":0,"#));
    }

    #[test]
    fn pipeline_recovers_from_sequence_gap_and_distinguishes_backpressure_from_fatal() {
        let mut pipeline = Pipeline::with_recording(
            480,
            32,
            false,
            1.0,
            "unused",
            Backend::Roar(RoarMode::Olr(
                Engine::new(480, 48000, false, false, false, 1.0).unwrap(),
            )),
            false,
            false,
        )
        .unwrap();
        let ptr = std::ptr::from_mut(&mut pipeline).cast::<c_void>();
        let pkt = make_bed_packet(0.25);

        // Fatal invalid arguments return -1 (not -2).
        assert_eq!(
            unsafe {
                submit_packet(
                    std::ptr::null_mut(),
                    0,
                    0,
                    1,
                    pkt.as_ptr(),
                    pkt.len(),
                    0,
                    0,
                    false,
                )
            },
            -1
        );
        assert_eq!(
            unsafe { submit_packet(ptr, 0, 0, 1, pkt.as_ptr(), pkt.len() - 4, 0, 0, false) },
            -1
        );

        // Drive 48 kHz / 480-frame stream with a single dropped sequence (skip seq = 10).
        for seq in (0u64..10).chain(11u64..=30) {
            loop {
                let rc =
                    unsafe { submit_packet(ptr, 0, seq, 1, pkt.as_ptr(), pkt.len(), 0, 0, false) };
                if rc == 0 {
                    break;
                }
                assert_eq!(rc, -2, "only transient backpressure (-2) is expected");
                std::thread::yield_now();
            }
        }
        assert_eq!(pipeline.failed.load(Ordering::Acquire), 0);

        // Exhaust input pool explicitly to verify distinct -2 backpressure return code.
        let mut drained = Vec::new();
        while let Ok(buf) = pipeline.free.try_pop() {
            drained.push(buf);
        }
        let rc_full = unsafe { submit_packet(ptr, 0, 31, 1, pkt.as_ptr(), pkt.len(), 0, 0, false) };
        assert_eq!(rc_full, -2);
        assert!(pipeline.backpressure_drops.load(Ordering::Relaxed) >= 1);
        for buf in drained {
            let _ = pipeline.free.try_push(buf);
        }
        // Submitting resumes cleanly once pool space returns.
        let rc_ok = unsafe { submit_packet(ptr, 0, 32, 1, pkt.as_ptr(), pkt.len(), 0, 0, false) };
        assert_eq!(rc_ok, 0);

        pipeline.finish();
        assert_eq!(pipeline.failed.load(Ordering::Acquire), 0);
        assert!(pipeline.report.contains("\"error\":null"));
        assert!(pipeline.report.contains("\"discontinuities\":2"));
    }

    #[test]
    fn pipeline_fatal_error_sets_worker_failed_and_returns_minus_one() {
        let mut pipeline = Pipeline::with_recording(
            480,
            4,
            false,
            1.0,
            "unused",
            Backend::Roar(RoarMode::Olr(
                Engine::new(480, 48000, false, false, false, 1.0).unwrap(),
            )),
            false,
            false,
        )
        .unwrap();
        let ptr = std::ptr::from_mut(&mut pipeline).cast::<c_void>();
        let bad = make_bed_packet(f32::NAN);

        assert_eq!(
            unsafe { submit_packet(ptr, 0, 0, 1, bad.as_ptr(), bad.len(), 0, 0, false) },
            0
        );
        // Wait for render worker to observe non-finite PCM and fail closed.
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        while pipeline.failed.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(pipeline.failed.load(Ordering::Acquire), 1);

        // Subsequent submits must return fatal -1, not transient -2.
        let good = make_bed_packet(0.25);
        assert_eq!(
            unsafe { submit_packet(ptr, 0, 1, 1, good.as_ptr(), good.len(), 0, 0, false) },
            -1
        );

        pipeline.finish();
        assert!(pipeline.report.contains("Nonfinite PCM"));
    }

    #[test]
    fn folded_714_pcm_bed_and_subsequent_audio_render_in_unified_modes() {
        let make_bed_packet = |types: &[u32], sample: f32| {
            let mut bytes = Vec::with_capacity(types.len() * (32 + 480 * 4));
            for (ident, &typ) in types.iter().enumerate() {
                for field in [ident as u32 + 1, 480, typ, 5] {
                    bytes.extend(field.to_le_bytes());
                }
                for field in [0.0f32, 0.0, 0.0, 1.0] {
                    bytes.extend(field.to_le_bytes());
                }
            }
            for ch in 0..types.len() {
                let value = sample * (ch as f32 + 1.0) * 0.05;
                for _ in 0..480 {
                    bytes.extend(value.to_le_bytes());
                }
            }
            bytes
        };
        let lane_8 = crate::unified_input::PCM;
        let bed_714 = make_bed_packet(&BED_TYPES, 1.0);
        let stereo = make_bed_packet(&[BED_TYPES[0], BED_TYPES[1]], 1.0);

        for compact in [false, true] {
            let mut engine = Engine::new_layout_with_storage(
                480, 48000, false, false, false, 1.0, 714, !compact,
            )
            .unwrap();
            if compact {
                let (_expansion, prepared) = Expansion::new(480);
                engine
                    .enable_compact(prepared, Arc::new(AtomicU64::new(0)))
                    .unwrap();
            } else {
                engine.enable_unified();
            }

            let out_folded = engine
                .process_sources(
                    0,
                    &[(lane_8, BED_TYPES.len(), &bed_714, 1)],
                    None,
                    true,
                    None,
                )
                .unwrap();
            assert_eq!(out_folded.len(), 480 * 12);
            assert!(out_folded.iter().all(|s| s.is_finite()));
            assert!(out_folded.iter().any(|&s| s.abs() > 1e-4));

            // Subsequent stereo stream after a lease change applies bounded 64-sample fade-in concealment.
            let out_next = engine
                .process_sources(1, &[(lane_8, 2, &stereo, 2)], None, true, None)
                .unwrap();
            assert_eq!(out_next.len(), 480 * 12);
            assert!(out_next.iter().all(|s| s.is_finite()));
            assert_eq!(out_next[0], 0.0);
            assert!(out_next[64..480].iter().all(|&s| (s - 0.05).abs() < 1e-6));
            assert_eq!(out_next[480], 0.0);
            assert!(
                out_next[480 + 64..960]
                    .iter()
                    .all(|&s| (s - 0.10).abs() < 1e-6)
            );
            assert_eq!(engine.ingest.source_leases[lane_8], 2);
            assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 1);
            assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn oversized_pcm_is_rejected_while_extended_and_unknown_types_keep_olr_live() {
        let mut engine = Engine::new(480, 48000, false, false, false, 1.0).unwrap();
        engine.enable_unified();
        let lane_8 = crate::unified_input::PCM;

        let make_packet = |types: &[u32]| {
            let mut bytes = Vec::with_capacity(types.len() * (32 + 480 * 4));
            for (ident, &typ) in types.iter().enumerate() {
                for field in [ident as u32 + 1, 480, typ, 5] {
                    bytes.extend(field.to_le_bytes());
                }
                for field in [0.0f32, 0.0, 0.0, 1.0] {
                    bytes.extend(field.to_le_bytes());
                }
            }
            bytes.resize(types.len() * (32 + 480 * 4), 0);
            bytes
        };

        let oversized = make_packet(&[2; PCM_CHANNELS + 1]);
        let err_budget = engine
            .process_sources(
                0,
                &[(lane_8, PCM_CHANNELS + 1, &oversized, 1)],
                None,
                true,
                None,
            )
            .unwrap_err();
        assert_eq!(err_budget, "PCM input exceeds its channel budget");

        let types = [8192, 16384, 32768, 65536, 131072, 262144, 524288, 1 << 20];
        let mut packet = make_packet(&types);
        for (i, plane) in packet[32 * types.len()..]
            .chunks_exact_mut(480 * 4)
            .enumerate()
        {
            for bytes in plane.chunks_exact_mut(4) {
                bytes.copy_from_slice(&((i + 1) as f32 / 32.).to_le_bytes());
            }
        }
        let output = engine
            .process_sources(0, &[(lane_8, types.len(), &packet, 1)], None, true, None)
            .unwrap();
        let rear_center = 5. / 32. * std::f32::consts::FRAC_1_SQRT_2;
        for (i, plane) in output.chunks_exact(480).enumerate() {
            let expected = match i {
                0 => 7. / 32.,
                1 => 9. / 32.,
                6 => 3. / 32. + rear_center,
                7 => 4. / 32. + rear_center,
                _ => 0.,
            };
            assert!(
                plane.iter().all(|x| (x - expected).abs() < 1e-6),
                "plane {i}"
            );
        }
        let next = make_bed_packet(0.25);
        let output = engine
            .process_sources(1, &[(lane_8, 1, &next, 1)], None, true, None)
            .unwrap();
        assert!(output[..480].iter().all(|x| (x - 0.25).abs() < 1e-6));
        assert_eq!(engine.ingest.mapping.unknown, 1);
    }

    #[test]
    fn upmixed_bed_sums_all_twelve_channels_including_heights() {
        let mut engine = Engine::new(480, 48000, false, false, false, 1.0).unwrap();
        engine.enable_unified();
        let mut upmixed = vec![0.0_f32; 480 * BED_TYPES.len()];
        for ch in 0..BED_TYPES.len() {
            let value = (ch as f32 + 1.0) * 0.05;
            upmixed[ch * 480..(ch + 1) * 480].fill(value);
        }
        let output = engine
            .process_sources(0, &[], None, true, Some(&upmixed))
            .unwrap();
        assert_eq!(output.len(), 480 * BED_TYPES.len());
        assert!(output.iter().all(|s| s.is_finite()));
        for ch in 0..BED_TYPES.len() {
            let expected = (ch as f32 + 1.0) * 0.05;
            assert!(
                output[ch * 480..(ch + 1) * 480]
                    .iter()
                    .all(|&s| (s - expected).abs() < 1e-6),
                "channel {ch} did not match expected upmixed level {expected}"
            );
        }
        for ch in 0..BED_TYPES.len() {
            let expected = (ch as f32 + 1.0) * 0.05;
            assert!(
                engine.ingest.bed[ch * 480..(ch + 1) * 480]
                    .iter()
                    .all(|&s| (s - expected).abs() < 1e-6),
                "bed channel {ch} was not populated"
            );
        }
    }

    #[test]
    fn leased_unified_source_lease_bump_applies_concealment_and_counts_discontinuity() {
        let pkt = make_bed_packet(0.5);
        for compact in [false, true] {
            let mut engine = Engine::new_layout_with_storage(
                480, 48000, false, false, false, 1.0, 714, !compact,
            )
            .unwrap();
            if compact {
                let (_expansion, prepared) = Expansion::new(480);
                engine
                    .enable_compact(prepared, Arc::new(AtomicU64::new(0)))
                    .unwrap();
            } else {
                engine.enable_unified();
            }

            // Initial lease acquisition (0 -> 1) must not trigger a spurious discontinuity.
            let out0 = engine
                .process_sources(0, &[(0, 1, &pkt, 1)], None, true, None)
                .unwrap();
            assert!((out0[0] - 0.5).abs() < 1e-6);
            assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 0);
            assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 0);

            // Contiguous block on same lease remains untouched.
            let out1 = engine
                .process_sources(1, &[(0, 1, &pkt, 1)], None, true, None)
                .unwrap();
            assert!((out1[0] - 0.5).abs() < 1e-6);
            assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 0);
            assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 0);

            // Per-lane source_lease bump (1 -> 2) with contiguous unified sequence triggers
            // bounded 64-sample fade-in concealment and increments discontinuity/resync counters.
            let out2 = engine
                .process_sources(2, &[(0, 1, &pkt, 2)], None, true, None)
                .unwrap();
            assert_eq!(out2[0], 0.0);
            assert!((out2[32] - 0.25).abs() < 1e-6);
            assert!((out2[64] - 0.5).abs() < 1e-6);
            assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 1);
            assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 1);

            // Next contiguous block on lease 2 returns to steady-state amplitude.
            let out3 = engine
                .process_sources(3, &[(0, 1, &pkt, 2)], None, true, None)
                .unwrap();
            assert!((out3[0] - 0.5).abs() < 1e-6);
            assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 1);
            assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn leased_unified_same_source_discontinuity_conceals_without_retiring_lease() {
        let pkt = make_bed_packet(0.5);
        for compact in [false, true] {
            let mut engine = Engine::new_layout_with_storage(
                480, 48000, false, false, false, 1.0, 714, !compact,
            )
            .unwrap();
            if compact {
                let (_expansion, prepared) = Expansion::new(480);
                engine
                    .enable_compact(prepared, Arc::new(AtomicU64::new(0)))
                    .unwrap();
            } else {
                engine.enable_unified();
            }

            let out0 = engine
                .process_sources(0, &[(0, 1, &pkt, 1)], None, true, None)
                .unwrap();
            assert!((out0[0] - 0.5).abs() < 1e-6);
            let out1 = engine
                .process_sources(1, &[(0, 1, &pkt, 1)], None, true, None)
                .unwrap();
            assert!((out1[0] - 0.5).abs() < 1e-6);
            assert_eq!(engine.ingest.mapping.retires, 0);

            // Same-source discontinuity flag on lease 1 applies 64-sample fade-in concealment
            // and increments discontinuity/resync counters without retiring the lane's state.
            let out2 = engine
                .process_sources(
                    2,
                    &[(0, 1, &pkt, 1 | SOURCE_LEASE_DISCONTINUITY)],
                    None,
                    true,
                    None,
                )
                .unwrap();
            assert_eq!(out2[0], 0.0);
            assert!((out2[32] - 0.25).abs() < 1e-6);
            assert!((out2[64] - 0.5).abs() < 1e-6);
            assert_eq!(engine.ingest.source_leases[0], 1);
            assert_eq!(engine.ingest.mapping.retires, 0);
            assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 1);
            assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 1);

            let out3 = engine
                .process_sources(3, &[(0, 1, &pkt, 1)], None, true, None)
                .unwrap();
            assert!((out3[0] - 0.5).abs() < 1e-6);
            assert_eq!(engine.ingest.source_leases[0], 1);
            assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 1);
            assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 1);
        }
        assert_eq!(unpack_source_lease(0), (0, false));
        assert_eq!(unpack_source_lease(SOURCE_LEASE_DISCONTINUITY), (0, true));
        assert_eq!(
            unpack_source_lease(7 | SOURCE_LEASE_DISCONTINUITY),
            (7, true)
        );
    }

    #[test]
    fn lane_only_discontinuity_isolates_fade_without_attenuating_other_lanes() {
        let primary_bed = make_bed_packet(0.5);
        let silent_aux = make_bed_packet(0.0);
        let active_aux = make_bed_packet(0.2);

        for compact in [false, true] {
            let mut engine = Engine::new_layout_with_storage(
                480, 48000, false, false, false, 1.0, 714, !compact,
            )
            .unwrap();
            if compact {
                let (_expansion, prepared) = Expansion::new(480);
                engine
                    .enable_compact(prepared, Arc::new(AtomicU64::new(0)))
                    .unwrap();
            } else {
                engine.enable_unified();
            }

            // Establish steady 0.5 primary bed on lane 0 and silent auxiliary bed on lane 1.
            let out0 = engine
                .process_sources(
                    0,
                    &[(0, 1, &primary_bed, 1), (1, 1, &silent_aux, 1)],
                    None,
                    true,
                    None,
                )
                .unwrap();
            assert!(out0[..480].iter().all(|&s| (s - 0.5).abs() < 1e-6));

            // A silent auxiliary discontinuity must not zero or attenuate the steady 0.5 primary bed.
            let out1 = engine
                .process_sources(
                    1,
                    &[
                        (0, 1, &primary_bed, 1),
                        (1, 1, &silent_aux, 1 | SOURCE_LEASE_DISCONTINUITY),
                    ],
                    None,
                    true,
                    None,
                )
                .unwrap();
            assert!(
                out1[..480].iter().all(|&s| (s - 0.5).abs() < 1e-6),
                "silent auxiliary discontinuity attenuated primary bed: out1[0]={}, out1[32]={}",
                out1[0],
                out1[32]
            );
            assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 1);
            assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 1);

            // A lease bump on auxiliary lane 1 fades only lane 1's 0.2 contribution while lane 0 stays 0.5.
            let out2 = engine
                .process_sources(
                    2,
                    &[(0, 1, &primary_bed, 1), (1, 1, &active_aux, 2)],
                    None,
                    true,
                    None,
                )
                .unwrap();
            assert!((out2[0] - 0.5).abs() < 1e-6);
            assert!((out2[32] - 0.6).abs() < 1e-6);
            assert!((out2[64] - 0.7).abs() < 1e-6);
            assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 2);
            assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 2);

            // Next steady block renders the full 0.7 sum from sample 0.
            let out3 = engine
                .process_sources(
                    3,
                    &[(0, 1, &primary_bed, 1), (1, 1, &active_aux, 2)],
                    None,
                    true,
                    None,
                )
                .unwrap();
            assert!(out3[..480].iter().all(|&s| (s - 0.7).abs() < 1e-6));
        }
    }

    #[test]
    fn upmixed_bed_rejects_non_finite_samples_without_mutating_bed() {
        for bad_sample in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut engine = Engine::new(480, 48000, false, false, false, 1.0).unwrap();
            engine.enable_unified();
            let mut upmixed = vec![0.1_f32; 480 * BED_TYPES.len()];
            upmixed[11 * 480 + 17] = bad_sample;
            let result = engine.process_sources(0, &[], None, true, Some(&upmixed));
            assert!(
                result.is_err(),
                "expected non-finite sample {bad_sample:?} to be rejected"
            );
            assert!(
                engine.ingest.bed.iter().all(|&s| s == 0.0),
                "bed buffer must not be mutated when upmixed_bed contains {bad_sample:?}"
            );
        }
    }

    #[test]
    fn process_unified_preserves_pcm_lease_and_discontinuity_across_upmix_and_fallback() {
        let make_stereo_packet = |sample: f32| {
            let types = [BED_TYPES[0], BED_TYPES[1]];
            let mut bytes = Vec::with_capacity(types.len() * (32 + 480 * 4));
            for (ident, &typ) in types.iter().enumerate() {
                for field in [ident as u32 + 1, 480, typ, 5] {
                    bytes.extend(field.to_le_bytes());
                }
                for field in [0.0f32, 0.0, 0.0, 1.0] {
                    bytes.extend(field.to_le_bytes());
                }
            }
            for _ in 0..types.len() {
                for _ in 0..480 {
                    bytes.extend(sample.to_le_bytes());
                }
            }
            bytes
        };
        let bed_bytes = make_stereo_packet(0.5);
        let pcm_bytes = make_stereo_packet(0.2);
        let mut upmixed = vec![0.0_f32; 480 * BED_TYPES.len()];
        upmixed[..480].fill(0.2);
        upmixed[480..960].fill(0.2);

        let make_packet =
            |lane: usize, seq: u64, data: &[u8], lease: u64, discontinuity: bool| Packet {
                lane,
                seq,
                count: 2,
                data: data.to_vec(),
                received: Instant::now(),
                capture_ns: 0,
                source_lease: lease,
                discontinuity,
                upmix_ticket: None,
                upmix_eligible: lane == crate::unified_input::PCM,
            };

        for compact in [false, true] {
            for tap_enabled in [false, true] {
                let mut engine = Engine::new_layout_with_storage(
                    480, 48000, false, false, false, 1.0, 714, !compact,
                )
                .unwrap();
                if compact {
                    let (_expansion, prepared) = Expansion::new(480);
                    engine
                        .enable_compact(prepared, Arc::new(AtomicU64::new(0)))
                        .unwrap();
                } else {
                    engine.enable_unified();
                }
                let mut backend = Backend::Roar(RoarMode::Olr(engine));
                let control = telemetry::Control::objects(true);
                if tap_enabled {
                    assert!(control.enable(true));
                }
                let mut producer = control.producer();
                assert_eq!(producer.active(), tap_enabled);

                let mut output = vec![0.0_f32; 480 * BED_TYPES.len()];
                let run_block = |backend: &mut Backend,
                                 producer: &mut telemetry::Producer,
                                 output: &mut [f32],
                                 seq: u64,
                                 pcm_lease: u64,
                                 pcm_disc: bool,
                                 upmix_ready: bool| {
                    let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                        std::array::from_fn(|_| None);
                    packets[0] = Some(make_packet(0, seq, &bed_bytes, 1, false));
                    packets[crate::unified_input::PCM] = Some(make_packet(
                        crate::unified_input::PCM,
                        seq,
                        &pcm_bytes,
                        pcm_lease,
                        pcm_disc,
                    ));
                    backend
                        .process_unified(
                            seq,
                            &packets,
                            producer,
                            output,
                            upmix_ready.then_some(upmixed.as_slice()),
                        )
                        .unwrap();
                };

                // Block 0: (lease=1, upmix=no) -> steady 0.5 + 0.2 = 0.7.
                run_block(&mut backend, &mut producer, &mut output, 0, 1, false, false);
                for ch in [0usize, 1] {
                    for frame in [0usize, 32, 64, 479] {
                        assert!(
                            (output[frame * 12 + ch] - 0.7).abs() < 1e-6,
                            "compact={compact} tap={tap_enabled} block 0 ch={ch} frame={frame}: {}",
                            output[frame * 12 + ch]
                        );
                    }
                }

                // Block 1: (lease=2, upmix=yes) -> lease bump fades only PCM/upmix (0.5/0.6/0.7)
                // and must not mix raw PCM twice.
                run_block(&mut backend, &mut producer, &mut output, 1, 2, false, true);
                for ch in [0usize, 1] {
                    assert!((output[ch] - 0.5).abs() < 1e-6);
                    assert!((output[32 * 12 + ch] - 0.6).abs() < 1e-6);
                    assert!((output[64 * 12 + ch] - 0.7).abs() < 1e-6);
                    assert!((output[479 * 12 + ch] - 0.7).abs() < 1e-6);
                }
                if let Backend::Roar(RoarMode::Olr(ref engine)) = backend {
                    assert_eq!(engine.ingest.source_leases[crate::unified_input::PCM], 2);
                    assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 1);
                    assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 1);
                } else {
                    unreachable!();
                }

                // Block 2: (lease=2, upmix=yes) -> steady 0.7 without double-mixing raw PCM.
                run_block(&mut backend, &mut producer, &mut output, 2, 2, false, true);
                for ch in [0usize, 1] {
                    for frame in [0usize, 32, 64, 479] {
                        assert!((output[frame * 12 + ch] - 0.7).abs() < 1e-6);
                    }
                }

                // Block 3: (lease=2, upmix=no) -> upmix->fallback on lease 2 must stay 0.7 without dipping.
                run_block(&mut backend, &mut producer, &mut output, 3, 2, false, false);
                for ch in [0usize, 1] {
                    for frame in [0usize, 32, 64, 479] {
                        assert!(
                            (output[frame * 12 + ch] - 0.7).abs() < 1e-6,
                            "compact={compact} tap={tap_enabled} fallback ch={ch} frame={frame}: {}",
                            output[frame * 12 + ch]
                        );
                    }
                }
                if let Backend::Roar(RoarMode::Olr(ref engine)) = backend {
                    assert_eq!(engine.ingest.source_leases[crate::unified_input::PCM], 2);
                    assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 1);
                    assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 1);
                } else {
                    unreachable!();
                }

                // Block 4: (lease=2, upmix=yes, discontinuity=true) -> same-source discontinuity
                // while upmix is ready fades only the upmixed PCM contribution even with tap off.
                run_block(&mut backend, &mut producer, &mut output, 4, 2, true, true);
                for ch in [0usize, 1] {
                    assert!((output[ch] - 0.5).abs() < 1e-6);
                    assert!((output[32 * 12 + ch] - 0.6).abs() < 1e-6);
                    assert!((output[64 * 12 + ch] - 0.7).abs() < 1e-6);
                    assert!((output[479 * 12 + ch] - 0.7).abs() < 1e-6);
                }
                if let Backend::Roar(RoarMode::Olr(ref engine)) = backend {
                    assert_eq!(engine.ingest.source_leases[crate::unified_input::PCM], 2);
                    assert_eq!(engine.ingest.discontinuities.load(Ordering::Relaxed), 2);
                    assert_eq!(engine.ingest.resync_count.load(Ordering::Relaxed), 2);
                } else {
                    unreachable!();
                }

                // Block 5: (lease=2, upmix=no) -> fallback after steady upmix stays 0.7.
                run_block(&mut backend, &mut producer, &mut output, 5, 2, false, false);
                for ch in [0usize, 1] {
                    for frame in [0usize, 32, 64, 479] {
                        assert!((output[frame * 12 + ch] - 0.7).abs() < 1e-6);
                    }
                }
                if tap_enabled {
                    let mut wire = vec![0; telemetry::OBJECT_SIZE];
                    assert_eq!(control.read(&mut wire), 32 + 4 * (48 + 480 * 4));
                    assert_eq!(u16::from_le_bytes(wire[6..8].try_into().unwrap()), 4);
                }
            }
        }
    }

    #[test]
    fn binaural_tail_obeys_device_capacity_and_keeps_dsp_frames_separate() {
        use crate::{output_pool::Release, output_processing::Config};
        use binaural::{NativeBinauralConfig, nsp_pipeline_create_binaural_live};
        use std::{ptr::null, time::Duration};

        // The ASIO owner may be busy for a service interval. Keep all leases
        // (including the last live one) until its 32 descriptors are occupied.
        const SLOTS: usize = 32;
        struct Device {
            leases: SyncSender<(usize, Release)>,
            full: SyncSender<()>,
            received: u64,
            dsp_tail: u64,
            blocks: usize,
            late_audio: bool,
        }
        unsafe extern "C" fn publish(
            context: *mut c_void,
            first: u64,
            pcm: *const f32,
            frames: u32,
            channels: u32,
            tail: u32,
            token: *mut c_void,
            release: Release,
        ) -> i32 {
            // Single writer; the test inspects the device only after finish.
            let device = unsafe { &mut *context.cast::<Device>() };
            if first != device.received + device.dsp_tail
                || channels != 2
                || !(1..=480).contains(&frames)
                || tail > 1
                || (tail == 0 && device.dsp_tail != 0)
            {
                return -22;
            }
            let samples = unsafe { slice::from_raw_parts(pcm, frames as usize * 2) };
            device.late_audio |= first > 32 * 480 && samples.iter().any(|s| s.abs() > 1e-7);
            if device.leases.try_send((token as usize, release)).is_err() {
                return -22; // rejected token remains owned by the writer
            }
            if tail == 0 {
                device.received += u64::from(frames);
            } else {
                device.dsp_tail += u64::from(frames);
            }
            device.blocks += 1;
            if device.blocks == SLOTS {
                let _ = device.full.try_send(());
            }
            0
        }

        let (leases, pending) = mpsc::sync_channel(SLOTS);
        let (full, ready) = mpsc::sync_channel(1);
        let mut device = Device {
            leases,
            full,
            received: 0,
            dsp_tail: 0,
            blocks: 0,
            late_audio: false,
        };
        let cfg = NativeBinauralConfig {
            size: size_of::<NativeBinauralConfig>() as u32,
            version: 1,
            mode: 1,
            match_loudness: 0,
            max_direct: 1,
            order: 3,
            radius_mm: 87.5,
            externalization: 1.,
            rt60: 0.8,
            dimensions: [4.2, 5., 2.8],
            front_db: 0.,
            lfe_db: 0.,
            angle: 30.,
            feed: -4.5,
            cutoff: 700.,
            delay_us: 220.,
            sofa: null(),
            brir: null(),
        };
        let dsp = Config {
            channels: 2,
            ..Config::default()
        };
        let data = make_bed_packet(0.125);
        let raw =
            unsafe { nsp_pipeline_create_binaural_live(64, c"".as_ptr(), 0, &cfg, 0, 0, null()) };
        assert!(!raw.is_null());
        let consumer = thread::spawn(move || {
            let saturated = ready.recv_timeout(Duration::from_secs(5)).is_ok();
            thread::sleep(Duration::from_millis(25));
            let mut returned = 0;
            while let Ok((token, release)) = pending.recv_timeout(Duration::from_secs(5)) {
                unsafe { release(token as *mut c_void) };
                returned += 1;
            }
            (saturated, returned)
        });
        let bound = unsafe {
            nsp_pipeline_set_native_pool_output(
                raw,
                &dsp,
                Some(publish),
                std::ptr::from_mut(&mut device).cast(),
            )
        };
        let submitted = unsafe { nsp_pipeline_submit(raw, 0, 1, data.as_ptr(), data.len()) };
        let mut pipeline = unsafe { Box::from_raw(raw.cast::<Pipeline>()) };
        pipeline.finish();
        drop(device.leases);
        drop(device.full);
        let (saturated, returned) = consumer.join().unwrap();
        assert_eq!((bound, submitted), (0, 0));
        assert!(
            pipeline.report.contains(r#""passed":true"#),
            "{}",
            pipeline.report
        );
        assert!(saturated && device.blocks > 2 * SLOTS && device.late_audio);
        assert_eq!(returned, device.blocks);
        assert_eq!(device.dsp_tail, u64::from(dsp.lookahead_frames));
        assert!(pipeline.report.contains(&format!(
            r#""rendererTailFrames":{},"outputFrames":{}"#,
            device.received - 480,
            device.received
        )));
    }

    #[test]
    fn pipeline_ffi_rejects_legacy_v1_440_byte_dsp_config_before_copy() {
        #[repr(C)]
        struct LegacyConfigV1 {
            size: u32,
            version: u32,
            channels: u32,
            sample_rate: u32,
            bypass: u32,
            limiter: u32,
            lookahead_frames: u32,
            reserved: u32,
            master: f64,
            ceiling: f64,
            release_ms: f64,
            trim: [f64; 32],
            delay_frames: [u32; 32],
        }
        assert_eq!(std::mem::size_of::<LegacyConfigV1>(), 440);

        unsafe extern "C" fn dummy_publish(
            _ctx: *mut c_void,
            _first: u64,
            _pcm: *const f32,
            _frames: u32,
            _channels: u32,
            _tail: u32,
            _token: *mut c_void,
            _release: crate::output_pool::Release,
        ) -> i32 {
            0
        }

        let pipeline = unsafe {
            nsp_pipeline_create_live(480, 4, 714, 0, 1.0, std::ptr::null(), c"".as_ptr(), 0)
        };
        assert!(!pipeline.is_null());

        let v1 = LegacyConfigV1 {
            size: std::mem::size_of::<LegacyConfigV1>() as u32,
            version: 1,
            channels: 12,
            sample_rate: 48000,
            bypass: 0,
            limiter: 1,
            lookahead_frames: 48,
            reserved: 0,
            master: 1.0,
            ceiling: 0.99,
            release_ms: 50.0,
            trim: [1.0; 32],
            delay_frames: [0; 32],
        };
        let v1_ptr = (&v1 as *const LegacyConfigV1).cast::<crate::output_processing::Config>();
        let tiny_v1_header: [u32; 2] = [440, 1];
        let tiny_ptr = tiny_v1_header
            .as_ptr()
            .cast::<crate::output_processing::Config>();

        assert_ne!(
            unsafe {
                nsp_pipeline_set_native_pool_output(
                    pipeline,
                    v1_ptr,
                    Some(dummy_publish),
                    std::ptr::null_mut(),
                )
            },
            0
        );
        assert_ne!(
            unsafe {
                nsp_pipeline_set_native_pool_output_v2(
                    pipeline,
                    tiny_ptr,
                    Some(dummy_publish),
                    std::ptr::null_mut(),
                    0.0,
                    std::ptr::null(),
                    0,
                )
            },
            0
        );
        assert_ne!(
            unsafe { nsp_pipeline_update_output_dsp(pipeline, v1_ptr) },
            0
        );
        assert_ne!(
            unsafe { nsp_pipeline_update_output_dsp(pipeline, tiny_ptr) },
            0
        );
        #[cfg(feature = "aoip-output")]
        {
            let dummy_net = crate::output_pool::aoip::NativeConfig {
                size: std::mem::size_of::<crate::output_pool::aoip::NativeConfig>() as u32,
                version: 2,
                interface_ip: [127, 0, 0, 1],
                master_ip: [127, 0, 0, 2],
                mac: [0; 12],
                name: [0; 32],
                prebuffer_frames: 480,
                tx_latency_us: 1000,
                frames_per_packet: 48,
            };
            assert_ne!(
                unsafe { nsp_pipeline_set_aoip_output(pipeline, v1_ptr, &dummy_net) },
                0
            );
            assert_ne!(
                unsafe { nsp_pipeline_set_aoip_route(pipeline, tiny_ptr, std::ptr::null(), 0) },
                0
            );
        }

        unsafe { nsp_pipeline_destroy(pipeline) };
    }

    #[test]
    fn lsac_backend_and_output_limiter_cap_full_scale_center_lfe_with_lr_balance() {
        let taps = 64usize;
        let peak_tap = 16usize;
        let filter_path = std::env::temp_dir().join(format!(
            "nsp_croksor_lsac_limiter_{}.nbf",
            std::process::id()
        ));
        let mut nbf = Vec::with_capacity(24 + 24 * taps * 4);
        nbf.extend_from_slice(b"NSPNBF01");
        nbf.extend_from_slice(&48000u32.to_le_bytes());
        nbf.extend_from_slice(&12u32.to_le_bytes());
        nbf.extend_from_slice(&(taps as u32).to_le_bytes());
        nbf.extend_from_slice(&0u32.to_le_bytes());
        for k in 0..24 {
            for t in 0..taps {
                // Symmetric 12-to-2 filter: FL->L (k=0), FR->R (k=13),
                // Center->L/R (k=2,14) and LFE->L/R (k=3,15) at unity gain.
                let sample = if t == peak_tap && matches!(k, 0 | 2 | 3 | 13 | 14 | 15) {
                    1.0f32
                } else {
                    0.0f32
                };
                nbf.extend_from_slice(&sample.to_le_bytes());
            }
        }
        std::fs::write(&filter_path, nbf).unwrap();

        let make_center_lfe_packet = |block: usize| {
            let types = [BED_TYPES[2], BED_TYPES[3]];
            let freqs = [200.0_f64, 60.0_f64];
            let mut bytes = Vec::with_capacity(types.len() * (32 + 480 * 4));
            for (ident, &typ) in types.iter().enumerate() {
                for field in [ident as u32 + 1, 480, typ, 5] {
                    bytes.extend(field.to_le_bytes());
                }
                for field in [0.0f32, 0.0, 0.0, 1.0] {
                    bytes.extend(field.to_le_bytes());
                }
            }
            for freq in freqs {
                for i in 0..480 {
                    let s = (2.0 * std::f64::consts::PI * freq * (block * 480 + i) as f64
                        / 48_000.0)
                        .sin() as f32;
                    bytes.extend(s.to_le_bytes());
                }
            }
            bytes
        };

        for highpass in [0.0, 130.0] {
            let engine =
                Engine::new_layout_with_storage(480, 48000, false, false, false, 1.0, 714, true)
                    .unwrap();
            let mut backend = lsac_backend(
                Backend::Roar(RoarMode::Olr(engine)),
                filter_path.to_str().unwrap(),
                480,
                true,
                0.5,
                highpass,
            )
            .unwrap();
            let mut processor =
                crate::output_processing::Processor::new(crate::output_processing::Config {
                    channels: 2,
                    ..Default::default()
                })
                .unwrap();
            let control = telemetry::Control::objects(false);
            let mut producer = control.producer();
            let mut stereo = vec![0.0_f32; 480 * 2];
            let mut pre_limiter_peak = 0.0_f32;
            let mut post_limiter_peak = 0.0_f32;
            let mut max_lr_diff = 0.0_f32;

            for block in 0..40 {
                let packet = make_center_lfe_packet(block);
                backend
                    .process_into(block as u64, 2, &packet, &mut producer, &mut stereo)
                    .unwrap();
                for &v in &stereo {
                    assert!(v.is_finite());
                    pre_limiter_peak = pre_limiter_peak.max(v.abs());
                }
                processor.process(&mut stereo).unwrap();
                for frame in 0..480 {
                    let l = stereo[frame * 2];
                    let r = stereo[frame * 2 + 1];
                    assert!(l.is_finite() && r.is_finite());
                    post_limiter_peak = post_limiter_peak.max(l.abs()).max(r.abs());
                    max_lr_diff = max_lr_diff.max((l - r).abs());
                }
            }

            assert!(
                pre_limiter_peak > 0.99,
                "expected unclamped LSAC headroom > 0.99 before output limiter (highpass={highpass}), got {pre_limiter_peak}"
            );
            assert!(
                post_limiter_peak <= 0.99 + 1e-4,
                "output limiter failed to cap full-scale Center+LFE within ceiling 0.99 (highpass={highpass}): got {post_limiter_peak}"
            );
            assert!(
                max_lr_diff < 1e-6,
                "inter-channel L/R balance skewed (highpass={highpass}): max |L-R| = {max_lr_diff}"
            );
        }

        let _ = std::fs::remove_file(filter_path);
    }

    #[test]
    fn running_pipeline_live_convolution_preserves_unchanged_ir_and_crossfades_replaced_ir() {
        fn write_mono_f32_wav(path: &std::path::Path, taps: &[f32]) {
            let data_bytes = (taps.len() * 4) as u32;
            let mut wav = Vec::with_capacity(44 + data_bytes as usize);
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
            wav.extend_from_slice(b"WAVE");
            wav.extend_from_slice(b"fmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
            wav.extend_from_slice(&1u16.to_le_bytes()); // mono
            wav.extend_from_slice(&48_000u32.to_le_bytes());
            wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
            wav.extend_from_slice(&4u16.to_le_bytes());
            wav.extend_from_slice(&32u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&data_bytes.to_le_bytes());
            for &s in taps {
                wav.extend_from_slice(&s.to_le_bytes());
            }
            std::fs::write(path, wav).unwrap();
        }

        struct Capture {
            fl_samples: Mutex<Vec<f32>>,
            blocks: AtomicUsize,
        }

        unsafe extern "C" fn capture_publish(
            ctx: *mut c_void,
            _first: u64,
            pcm: *const f32,
            frames: u32,
            channels: u32,
            _tail: u32,
            token: *mut c_void,
            release: crate::output_pool::Release,
        ) -> i32 {
            let cap = unsafe { &*(ctx as *const Capture) };
            let ch = channels as usize;
            let n = frames as usize;
            let data = unsafe { slice::from_raw_parts(pcm, n * ch) };
            {
                let mut fl = cap.fl_samples.lock().unwrap();
                for f in 0..n {
                    fl.push(data[f * ch]);
                }
            }
            cap.blocks.fetch_add(1, Ordering::Release);
            if !token.is_null() {
                unsafe { release(token) };
            }
            0
        }

        let pid = std::process::id();
        let ir_neg1_path =
            std::env::temp_dir().join(format!("nsp_croksor_live_conv_neg1_{pid}.wav"));
        let ir_neg05_path =
            std::env::temp_dir().join(format!("nsp_croksor_live_conv_neg05_{pid}.wav"));
        write_mono_f32_wav(&ir_neg1_path, &[-1.0]);
        write_mono_f32_wav(&ir_neg05_path, &[-0.5]);

        let ir_neg1_c = std::ffi::CString::new(ir_neg1_path.to_str().unwrap()).unwrap();
        let ir_neg05_c = std::ffi::CString::new(ir_neg05_path.to_str().unwrap()).unwrap();

        let make_conv_cfg = |path: &std::ffi::CString| NativeConvolutionConfig {
            size: std::mem::size_of::<NativeConvolutionConfig>() as u32,
            version: CONVOLUTION_CONFIG_ABI_VERSION,
            enabled: 1,
            channel_file_count: 0,
            gain_db: 0.0,
            global_file: path.as_ptr(),
            channel_files: std::ptr::null(),
        };

        let capture = Box::new(Capture {
            fl_samples: Mutex::new(Vec::new()),
            blocks: AtomicUsize::new(0),
        });
        let cap_ptr = (&*capture as *const Capture).cast_mut().cast::<c_void>();

        let pipeline = unsafe {
            nsp_pipeline_create_live(480, 16, 714, 0, 1.0, std::ptr::null(), c"".as_ptr(), 0)
        };
        assert!(!pipeline.is_null());

        let dsp_cfg = crate::output_processing::Config {
            channels: 12,
            limiter: 0,
            lookahead_frames: 0,
            ..crate::output_processing::Config::default()
        };
        assert_eq!(
            unsafe {
                nsp_pipeline_set_native_pool_output(
                    pipeline,
                    &dsp_cfg,
                    Some(capture_publish),
                    cap_ptr,
                )
            },
            0
        );

        let neg1_cfg = make_conv_cfg(&ir_neg1_c);
        let neg05_cfg = make_conv_cfg(&ir_neg05_c);
        let mut max_taps = 0u32;
        assert_eq!(
            unsafe { nsp_pipeline_set_output_convolution(pipeline, &neg1_cfg, &mut max_taps) },
            0
        );
        assert_eq!(max_taps, 1);

        let pkt = make_bed_packet(0.5);
        let wait_for_blocks = |target: usize| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while capture.blocks.load(Ordering::Acquire) < target {
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for {target} published blocks (got {})",
                    capture.blocks.load(Ordering::Acquire)
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };

        // Submit initial blocks so the writer thread takes ownership of `pool_sink`.
        for seq in 0u64..2 {
            assert_eq!(
                unsafe { nsp_pipeline_submit(pipeline, seq, 1, pkt.as_ptr(), pkt.len()) },
                0
            );
        }
        wait_for_blocks(2);
        {
            let p_ref = unsafe { &*(pipeline as *const Pipeline) };
            assert!(
                p_ref.pool_sink.lock().unwrap().is_none(),
                "writer thread should own pool_sink after first dequeue"
            );
        }
        let phase1_len = {
            let fl = capture.fl_samples.lock().unwrap();
            assert_eq!(fl.len(), 2 * 480);
            for (i, &s) in fl.iter().enumerate() {
                assert!(
                    (s - (-0.5)).abs() < 1e-5,
                    "initial settled FL sample[{i}] expected -0.5, got {s}"
                );
            }
            fl.len()
        };

        // 1) Resubmit unchanged IR on the running pipeline -> must reach live_conv and preserve -0.5.
        max_taps = 0;
        assert_eq!(
            unsafe { nsp_pipeline_set_output_convolution(pipeline, &neg1_cfg, &mut max_taps) },
            0
        );
        assert_eq!(max_taps, 1);
        for seq in 2u64..4 {
            assert_eq!(
                unsafe { nsp_pipeline_submit(pipeline, seq, 1, pkt.as_ptr(), pkt.len()) },
                0
            );
        }
        wait_for_blocks(4);
        let phase2_len = {
            let fl = capture.fl_samples.lock().unwrap();
            assert_eq!(fl.len(), 4 * 480);
            for (i, &s) in fl[phase1_len..].iter().enumerate() {
                assert!(
                    s < 0.0 && (s - (-0.5)).abs() < 1e-5,
                    "unchanged IR live reload perturbed running pipeline FL[{i}]: {s}"
                );
            }
            fl.len()
        };

        // 2) Replace IR (-1.0 -> -0.5) on the running pipeline -> must reach live_conv and
        //    crossfade smoothly from -0.5 to -0.25 without dipping to dry +0.5.
        max_taps = 0;
        assert_eq!(
            unsafe { nsp_pipeline_set_output_convolution(pipeline, &neg05_cfg, &mut max_taps) },
            0
        );
        assert_eq!(max_taps, 1);
        for seq in 4u64..6 {
            assert_eq!(
                unsafe { nsp_pipeline_submit(pipeline, seq, 1, pkt.as_ptr(), pkt.len()) },
                0
            );
        }
        wait_for_blocks(6);
        {
            let fl = capture.fl_samples.lock().unwrap();
            assert_eq!(fl.len(), 6 * 480);
            let phase3 = &fl[phase2_len..];
            let mut prev = fl[phase2_len - 1];
            let mut max_step = 0.0_f32;
            for (i, &s) in phase3.iter().enumerate() {
                assert!(
                    (-0.501..=-0.249).contains(&s),
                    "replaced IR on running pipeline dipped outside [-0.5, -0.25] at frame {i}: {s}"
                );
                max_step = max_step.max((s - prev).abs());
                prev = s;
            }
            assert!(
                max_step < 0.005,
                "unexpected click during running-pipeline IR replacement: max_step={max_step}"
            );
            for (i, &s) in phase3[300..].iter().enumerate() {
                assert!(
                    (s - (-0.25)).abs() < 1e-5,
                    "running-pipeline IR replacement did not settle to -0.25 at frame {}: {s}",
                    300 + i
                );
            }
        }

        let mut report = [0u8; 256];
        let _ = unsafe { nsp_pipeline_finish(pipeline, report.as_mut_ptr(), report.len()) };
        unsafe { nsp_pipeline_destroy(pipeline) };
        let _ = std::fs::remove_file(ir_neg1_path);
        let _ = std::fs::remove_file(ir_neg05_path);
    }

    #[test]
    fn two_phase_snapshot_reload_prepares_all_pipelines_from_one_snapshot_and_rolls_back_on_failure()
     {
        fn write_mono_f32_wav(path: &std::path::Path, taps: &[f32]) {
            let data_bytes = (taps.len() * 4) as u32;
            let mut wav = Vec::with_capacity(44 + data_bytes as usize);
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
            wav.extend_from_slice(b"WAVE");
            wav.extend_from_slice(b"fmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&3u16.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&48_000u32.to_le_bytes());
            wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
            wav.extend_from_slice(&4u16.to_le_bytes());
            wav.extend_from_slice(&32u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&data_bytes.to_le_bytes());
            for &s in taps {
                wav.extend_from_slice(&s.to_le_bytes());
            }
            std::fs::write(path, wav).unwrap();
        }

        struct Capture {
            fl_samples: Mutex<Vec<f32>>,
            blocks: AtomicUsize,
        }

        unsafe extern "C" fn capture_publish(
            ctx: *mut c_void,
            _first: u64,
            pcm: *const f32,
            frames: u32,
            channels: u32,
            _tail: u32,
            token: *mut c_void,
            release: crate::output_pool::Release,
        ) -> i32 {
            let cap = unsafe { &*(ctx as *const Capture) };
            let ch = channels as usize;
            let n = frames as usize;
            let data = unsafe { slice::from_raw_parts(pcm, n * ch) };
            {
                let mut fl = cap.fl_samples.lock().unwrap();
                for f in 0..n {
                    fl.push(data[f * ch]);
                }
            }
            cap.blocks.fetch_add(1, Ordering::Release);
            if !token.is_null() {
                unsafe { release(token) };
            }
            0
        }

        let pid = std::process::id();
        let ir_path = std::env::temp_dir().join(format!("nsp_croksor_snapshot_ir_{pid}.wav"));
        write_mono_f32_wav(&ir_path, &[-1.0_f32]);
        let ir_c = std::ffi::CString::new(ir_path.to_str().unwrap()).unwrap();

        let cap0 = Box::new(Capture {
            fl_samples: Mutex::new(Vec::new()),
            blocks: AtomicUsize::new(0),
        });
        let cap1 = Box::new(Capture {
            fl_samples: Mutex::new(Vec::new()),
            blocks: AtomicUsize::new(0),
        });
        let p0 = unsafe {
            nsp_pipeline_create_live(480, 16, 714, 0, 1.0, std::ptr::null(), c"".as_ptr(), 0)
        };
        let p1 = unsafe {
            nsp_pipeline_create_live(480, 16, 714, 0, 1.0, std::ptr::null(), c"".as_ptr(), 0)
        };
        // p_unconfigured has no native pool output attached so prepare must fail on it.
        let p_unconfigured = unsafe {
            nsp_pipeline_create_live(480, 16, 714, 0, 1.0, std::ptr::null(), c"".as_ptr(), 0)
        };
        assert!(!p0.is_null() && !p1.is_null() && !p_unconfigured.is_null());

        let initial_dsp = crate::output_processing::Config {
            channels: 12,
            sample_rate: 48_000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            ..crate::output_processing::Config::default()
        };
        assert_eq!(
            unsafe {
                nsp_pipeline_set_native_pool_output(
                    p0,
                    &initial_dsp,
                    Some(capture_publish),
                    (&*cap0 as *const Capture) as *mut c_void,
                )
            },
            0
        );
        assert_eq!(
            unsafe {
                nsp_pipeline_set_native_pool_output(
                    p1,
                    &initial_dsp,
                    Some(capture_publish),
                    (&*cap1 as *const Capture) as *mut c_void,
                )
            },
            0
        );

        // Load a single snapshot from disk, then immediately delete the WAV file so any
        // per-pipeline re-read would fail.
        let conv_cfg = NativeConvolutionConfig {
            size: std::mem::size_of::<NativeConvolutionConfig>() as u32,
            version: CONVOLUTION_CONFIG_ABI_VERSION,
            enabled: 1,
            channel_file_count: 0,
            gain_db: 0.0,
            global_file: ir_c.as_ptr(),
            channel_files: std::ptr::null(),
        };
        let mut max_taps = 0u32;
        let mut snapshot: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { nsp_convolution_snapshot_create(&conv_cfg, 12, &mut max_taps, &mut snapshot) },
            0
        );
        assert_eq!(max_taps, 1);
        assert!(!snapshot.is_null());
        std::fs::remove_file(&ir_path).unwrap();

        let next_dsp = crate::output_processing::Config {
            master: 0.5,
            ..initial_dsp
        };

        // Phase A: p0 prepares cleanly, p_unconfigured fails -> discard p0 and verify p0 stays at master=1.0, dry.
        let mut prep0: *mut c_void = std::ptr::null_mut();
        let mut prep_bad: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { nsp_pipeline_prepare_output_reload(p0, &next_dsp, snapshot, &mut prep0) },
            0
        );
        assert_ne!(
            unsafe {
                nsp_pipeline_prepare_output_reload(
                    p_unconfigured,
                    &next_dsp,
                    snapshot,
                    &mut prep_bad,
                )
            },
            0
        );
        assert!(prep_bad.is_null());
        unsafe { nsp_pipeline_discard_output_reload(prep0) };

        let pkt = make_bed_packet(0.5);
        assert_eq!(
            unsafe { nsp_pipeline_submit(p0, 0, 1, pkt.as_ptr(), pkt.len()) },
            0
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while cap0.blocks.load(Ordering::Acquire) < 1 {
            assert!(Instant::now() < deadline, "timed out waiting for p0 block");
            thread::sleep(std::time::Duration::from_millis(2));
        }
        {
            let fl = cap0.fl_samples.lock().unwrap();
            assert!(
                (fl[479] - 0.5).abs() < 1e-5,
                "p0 mutated after discard: {}",
                fl[479]
            );
        }

        // Phase B: prepare both p0 and p1 from the SAME snapshot (with WAV already deleted) and commit both.
        let mut prep_ok0: *mut c_void = std::ptr::null_mut();
        let mut prep_ok1: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { nsp_pipeline_prepare_output_reload(p0, &next_dsp, snapshot, &mut prep_ok0) },
            0
        );
        assert_eq!(
            unsafe { nsp_pipeline_prepare_output_reload(p1, &next_dsp, snapshot, &mut prep_ok1) },
            0
        );
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(prep_ok0) }, 0);
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(prep_ok1) }, 0);
        unsafe { nsp_convolution_snapshot_destroy(snapshot) };

        for seq in 1..=6u64 {
            assert_eq!(
                unsafe { nsp_pipeline_submit(p0, seq, 1, pkt.as_ptr(), pkt.len()) },
                0
            );
            assert_eq!(
                unsafe { nsp_pipeline_submit(p1, seq - 1, 1, pkt.as_ptr(), pkt.len()) },
                0
            );
        }
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while cap0.blocks.load(Ordering::Acquire) < 7 || cap1.blocks.load(Ordering::Acquire) < 6 {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for committed blocks"
            );
            thread::sleep(std::time::Duration::from_millis(2));
        }
        {
            let fl0 = cap0.fl_samples.lock().unwrap();
            let fl1 = cap1.fl_samples.lock().unwrap();
            // Settled output: 0.5 input * 0.5 master * (-1.0 IR) = -0.25 on both pipelines.
            assert!(
                (fl0[fl0.len() - 1] - (-0.25)).abs() < 1e-5,
                "p0 did not settle to -0.25: {}",
                fl0[fl0.len() - 1]
            );
            assert!(
                (fl1[fl1.len() - 1] - (-0.25)).abs() < 1e-5,
                "p1 did not settle to -0.25: {}",
                fl1[fl1.len() - 1]
            );
        }

        let mut report = [0u8; 256];
        let _ = unsafe { nsp_pipeline_finish(p0, report.as_mut_ptr(), report.len()) };
        let _ = unsafe { nsp_pipeline_finish(p1, report.as_mut_ptr(), report.len()) };
        let _ = unsafe { nsp_pipeline_finish(p_unconfigured, report.as_mut_ptr(), report.len()) };
        unsafe {
            nsp_pipeline_destroy(p0);
            nsp_pipeline_destroy(p1);
            nsp_pipeline_destroy(p_unconfigured);
        }
    }

    #[test]
    fn two_phase_snapshot_reload_preserves_mute_invert_mask_on_failure_and_restores_after_solo() {
        use std::ffi::CString;

        struct MultiCapture {
            blocks: AtomicUsize,
            ch_last: Mutex<[f32; 4]>,
        }
        unsafe extern "C" fn capture_publish(
            ctx: *mut c_void,
            _first: u64,
            samples: *const f32,
            frames: u32,
            channels: u32,
            _tail: u32,
            token: *mut c_void,
            release: crate::output_pool::Release,
        ) -> i32 {
            let cap = unsafe { &*(ctx as *const MultiCapture) };
            let slice = unsafe { slice::from_raw_parts(samples, (frames * channels) as usize) };
            let last_base = (frames as usize - 1) * channels as usize;
            let mut guard = cap.ch_last.lock().unwrap();
            for ch in 0..4 {
                guard[ch] = slice[last_base + ch];
            }
            cap.blocks.fetch_add(1, Ordering::Release);
            if !token.is_null() {
                unsafe { release(token) };
            }
            0
        }

        let write_wav = |path: &std::path::Path, tap: f32| {
            let data_size = 4u32;
            let mut wav = Vec::with_capacity(44 + data_size as usize);
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + data_size).to_le_bytes());
            wav.extend_from_slice(b"WAVE");
            wav.extend_from_slice(b"fmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&3u16.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&48_000u32.to_le_bytes());
            wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
            wav.extend_from_slice(&4u16.to_le_bytes());
            wav.extend_from_slice(&32u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&data_size.to_le_bytes());
            wav.extend_from_slice(&tap.to_le_bytes());
            std::fs::write(path, wav).unwrap();
        };

        let make_4ch_bed_packet = |value: f32| {
            let mut bytes = Vec::with_capacity(4 * (32 + 480 * 4));
            for (ch, &bed_type) in BED_TYPES.iter().enumerate().take(4) {
                for field in [(ch + 1) as u32, 480, bed_type, 0] {
                    bytes.extend(field.to_le_bytes());
                }
                for field in [0.0f32, 0.0, 0.0, 1.0] {
                    bytes.extend(field.to_le_bytes());
                }
            }
            for _ in 0..4usize {
                for _ in 0..480 {
                    bytes.extend(value.to_le_bytes());
                }
            }
            bytes
        };

        let make_snapshot = |path: &std::path::Path| -> *mut c_void {
            let c_path = CString::new(path.to_str().unwrap()).unwrap();
            let cfg = NativeConvolutionConfig {
                size: std::mem::size_of::<NativeConvolutionConfig>() as u32,
                version: CONVOLUTION_CONFIG_ABI_VERSION,
                enabled: 1,
                channel_file_count: 0,
                gain_db: 0.0,
                global_file: c_path.as_ptr(),
                channel_files: std::ptr::null(),
            };
            let mut max_taps = 0u32;
            let mut snap: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                unsafe { nsp_convolution_snapshot_create(&cfg, 12, &mut max_taps, &mut snap) },
                0
            );
            assert!(!snap.is_null());
            snap
        };

        let pid = std::process::id();
        let ir_a_path = std::env::temp_dir().join(format!("nsp_solo_conv_a_{pid}.wav"));
        let ir_b_path = std::env::temp_dir().join(format!("nsp_solo_conv_b_{pid}.wav"));
        write_wav(&ir_a_path, -1.0);
        write_wav(&ir_b_path, -0.5);

        let orig_mute_mask = 1u32 << 1; // FR muted
        let orig_invert_mask = 1u32 << 2; // FC inverted
        let solo_fl_mask = 0xFFEu32; // Solo FL (ch 0) across 12ch

        let p0 = unsafe {
            nsp_pipeline_create_live(480, 16, 714, 0, 1.0, std::ptr::null(), c"".as_ptr(), 0)
        };
        let p_bad = unsafe {
            nsp_pipeline_create_live(480, 16, 714, 0, 1.0, std::ptr::null(), c"".as_ptr(), 0)
        };
        assert!(!p0.is_null() && !p_bad.is_null());
        let cap0 = Box::new(MultiCapture {
            blocks: AtomicUsize::new(0),
            ch_last: Mutex::new([0.0; 4]),
        });
        let base_dsp = crate::output_processing::Config {
            channels: 12,
            sample_rate: 48_000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            mute_mask: orig_mute_mask,
            invert_mask: orig_invert_mask,
            ..crate::output_processing::Config::default()
        };
        assert_eq!(
            unsafe {
                nsp_pipeline_set_native_pool_output(
                    p0,
                    &base_dsp,
                    Some(capture_publish),
                    (&*cap0 as *const MultiCapture) as *mut c_void,
                )
            },
            0
        );

        let pkt = make_4ch_bed_packet(0.5);
        let mut seq = 0u64;
        let mut push_and_wait = |count: usize| {
            let target = cap0.blocks.load(Ordering::Acquire) + count;
            for _ in 0..count {
                assert_eq!(
                    unsafe { nsp_pipeline_submit(p0, seq, 4, pkt.as_ptr(), pkt.len()) },
                    0
                );
                seq += 1;
            }
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while cap0.blocks.load(Ordering::Acquire) < target {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for pipeline blocks"
                );
                thread::sleep(std::time::Duration::from_millis(2));
            }
            *cap0.ch_last.lock().unwrap()
        };

        // 1. Apply Solo FL + IR A (-1.0) via two-phase snapshot reload.
        let solo_dsp = crate::output_processing::Config {
            mute_mask: solo_fl_mask,
            ..base_dsp
        };
        let snap_a = make_snapshot(&ir_a_path);
        let mut prep: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { nsp_pipeline_prepare_output_reload(p0, &solo_dsp, snap_a, &mut prep) },
            0
        );
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(prep) }, 0);
        unsafe { nsp_convolution_snapshot_destroy(snap_a) };
        let out_solo_a = push_and_wait(6);
        assert!(
            (out_solo_a[0] - (-0.5)).abs() < 1e-5,
            "FL Solo IR A: {:?}",
            out_solo_a
        );
        assert!(
            out_solo_a[1].abs() < 1e-6 && out_solo_a[2].abs() < 1e-6 && out_solo_a[3].abs() < 1e-6
        );

        // 2. Failed two-phase reload (p0 prepares new mask + IR B, p_bad fails -> discard p0)
        // must leave Solo mask and IR A completely unchanged.
        let bad_dsp = crate::output_processing::Config {
            mute_mask: 0,
            invert_mask: 0,
            ..base_dsp
        };
        let snap_b = make_snapshot(&ir_b_path);
        let mut prep_discard: *mut c_void = std::ptr::null_mut();
        let mut prep_fail: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { nsp_pipeline_prepare_output_reload(p0, &bad_dsp, snap_b, &mut prep_discard) },
            0
        );
        assert_ne!(
            unsafe { nsp_pipeline_prepare_output_reload(p_bad, &bad_dsp, snap_b, &mut prep_fail) },
            0
        );
        assert!(prep_fail.is_null());
        unsafe { nsp_pipeline_discard_output_reload(prep_discard) };
        let out_after_fail = push_and_wait(2);
        assert!(
            (out_after_fail[0] - (-0.5)).abs() < 1e-5,
            "FL mutated on failed reload: {:?}",
            out_after_fail
        );
        assert!(
            out_after_fail[1].abs() < 1e-6
                && out_after_fail[2].abs() < 1e-6
                && out_after_fail[3].abs() < 1e-6
        );

        // 3. IR swap (IR B = -0.5) during Solo -> FL becomes -0.25, non-solo channels stay muted.
        let mut prep_swap: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { nsp_pipeline_prepare_output_reload(p0, &solo_dsp, snap_b, &mut prep_swap) },
            0
        );
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(prep_swap) }, 0);
        let out_solo_b = push_and_wait(3);
        assert!(
            (out_solo_b[0] - (-0.25)).abs() < 1e-5,
            "FL Solo IR B: {:?}",
            out_solo_b
        );
        assert!(
            out_solo_b[1].abs() < 1e-6 && out_solo_b[2].abs() < 1e-6 && out_solo_b[3].abs() < 1e-6
        );

        // 4. Clear Solo -> restore original mute_mask (FR muted) and invert_mask (FC inverted) with IR B active.
        let mut prep_clear: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { nsp_pipeline_prepare_output_reload(p0, &base_dsp, snap_b, &mut prep_clear) },
            0
        );
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(prep_clear) }, 0);
        unsafe { nsp_convolution_snapshot_destroy(snap_b) };
        let out_restored = push_and_wait(6);
        assert!(
            (out_restored[0] - (-0.25)).abs() < 1e-5,
            "FL restored: {:?}",
            out_restored
        );
        assert!(
            out_restored[1].abs() < 1e-6,
            "FR restored muted: {:?}",
            out_restored
        );
        assert!(
            (out_restored[2] - 0.25).abs() < 1e-5,
            "FC restored inverted with IR B: {:?}",
            out_restored
        );
        assert!(
            (out_restored[3] - (-0.25)).abs() < 1e-5,
            "LFE restored with IR B: {:?}",
            out_restored
        );

        let _ = std::fs::remove_file(&ir_a_path);
        let _ = std::fs::remove_file(&ir_b_path);
        let mut report = [0u8; 256];
        let _ = unsafe { nsp_pipeline_finish(p0, report.as_mut_ptr(), report.len()) };
        let _ = unsafe { nsp_pipeline_finish(p_bad, report.as_mut_ptr(), report.len()) };
        unsafe {
            nsp_pipeline_destroy(p0);
            nsp_pipeline_destroy(p_bad);
        }
    }

    #[test]
    fn transient_mask_only_reload_preserves_loaded_ir_when_wav_removed_or_replaced_and_legacy_bypass_still_clears()
     {
        use std::ffi::CString;

        struct StereoCapture {
            blocks: AtomicUsize,
            lr_last: Mutex<[f32; 2]>,
        }
        unsafe extern "C" fn capture_publish(
            ctx: *mut c_void,
            _first: u64,
            samples: *const f32,
            frames: u32,
            channels: u32,
            _tail: u32,
            token: *mut c_void,
            release: crate::output_pool::Release,
        ) -> i32 {
            let cap = unsafe { &*(ctx as *const StereoCapture) };
            let slice = unsafe { slice::from_raw_parts(samples, (frames * channels) as usize) };
            let last_base = (frames as usize - 1) * channels as usize;
            let mut guard = cap.lr_last.lock().unwrap();
            guard[0] = slice[last_base];
            guard[1] = slice[last_base + 1];
            cap.blocks.fetch_add(1, Ordering::Release);
            if !token.is_null() {
                unsafe { release(token) };
            }
            0
        }

        let write_wav = |path: &std::path::Path, tap: f32| {
            let data_size = 4u32;
            let mut wav = Vec::with_capacity(44 + data_size as usize);
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + data_size).to_le_bytes());
            wav.extend_from_slice(b"WAVE");
            wav.extend_from_slice(b"fmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&3u16.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&48_000u32.to_le_bytes());
            wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
            wav.extend_from_slice(&4u16.to_le_bytes());
            wav.extend_from_slice(&32u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&data_size.to_le_bytes());
            wav.extend_from_slice(&tap.to_le_bytes());
            std::fs::write(path, wav).unwrap();
        };

        let make_stereo_bed_packet = |value: f32| {
            let mut bytes = Vec::with_capacity(2 * (32 + 480 * 4));
            for (ch, &bed_type) in BED_TYPES.iter().enumerate().take(2) {
                for field in [(ch + 1) as u32, 480, bed_type, 0] {
                    bytes.extend(field.to_le_bytes());
                }
                for field in [0.0f32, 0.0, 0.0, 1.0] {
                    bytes.extend(field.to_le_bytes());
                }
            }
            for _ in 0..2usize {
                for _ in 0..480 {
                    bytes.extend(value.to_le_bytes());
                }
            }
            bytes
        };

        let pid = std::process::id();
        let ir_path = std::env::temp_dir().join(format!("nsp_transient_solo_ir_{pid}.wav"));
        // Use -1.0 tap so convolved output (-0.125) is distinguishable from dry bypass (+0.125)
        // and from a replaced WAV (+0.5 -> +0.0625).
        write_wav(&ir_path, -1.0);

        let p = unsafe {
            nsp_pipeline_create_live(480, 16, 714, 0, 1.0, std::ptr::null(), c"".as_ptr(), 0)
        };
        assert!(!p.is_null());
        let cap = Box::new(StereoCapture {
            blocks: AtomicUsize::new(0),
            lr_last: Mutex::new([0.0; 2]),
        });
        let base_dsp = crate::output_processing::Config {
            channels: 12,
            sample_rate: 48_000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            mute_mask: 0,
            invert_mask: 0,
            ..crate::output_processing::Config::default()
        };
        assert_eq!(
            unsafe {
                nsp_pipeline_set_native_pool_output(
                    p,
                    &base_dsp,
                    Some(capture_publish),
                    (&*cap as *const StereoCapture) as *mut c_void,
                )
            },
            0
        );

        let c_path = CString::new(ir_path.to_str().unwrap()).unwrap();
        let enabled_conv = NativeConvolutionConfig {
            size: std::mem::size_of::<NativeConvolutionConfig>() as u32,
            version: CONVOLUTION_CONFIG_ABI_VERSION,
            enabled: 1,
            channel_file_count: 0,
            gain_db: 0.0,
            global_file: c_path.as_ptr(),
            channel_files: std::ptr::null(),
        };
        let mut max_taps = 0u32;
        let mut snap: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { nsp_convolution_snapshot_create(&enabled_conv, 12, &mut max_taps, &mut snap) },
            0
        );
        let mut prep: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { nsp_pipeline_prepare_output_reload(p, &base_dsp, snap, &mut prep) },
            0
        );
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(prep) }, 0);
        unsafe { nsp_convolution_snapshot_destroy(snap) };

        let pkt = make_stereo_bed_packet(0.125);
        let mut seq = 0u64;
        let mut push_and_wait = |count: usize| {
            let target = cap.blocks.load(Ordering::Acquire) + count;
            for _ in 0..count {
                assert_eq!(
                    unsafe { nsp_pipeline_submit(p, seq, 2, pkt.as_ptr(), pkt.len()) },
                    0
                );
                seq += 1;
            }
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while cap.blocks.load(Ordering::Acquire) < target {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for pipeline blocks"
                );
                thread::sleep(std::time::Duration::from_millis(2));
            }
            *cap.lr_last.lock().unwrap()
        };

        // Initial steady output with -1.0 IR and 0.125 stereo bed input: [-0.125, -0.125].
        let out_initial = push_and_wait(6);
        assert!(
            (out_initial[0] - (-0.125)).abs() < 1e-5 && (out_initial[1] - (-0.125)).abs() < 1e-5,
            "initial convolved output: {:?}",
            out_initial
        );

        // 1. Transient Left Solo (conv_snapshot = null -> preserve loaded IR): [-0.125, 0.0].
        let solo_l_dsp = crate::output_processing::Config {
            mute_mask: 0xFFEu32,
            ..base_dsp
        };
        let mut prep_solo: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                nsp_pipeline_prepare_output_reload(p, &solo_l_dsp, std::ptr::null(), &mut prep_solo)
            },
            0
        );
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(prep_solo) }, 0);
        let out_solo_l = push_and_wait(6);
        assert!(
            (out_solo_l[0] - (-0.125)).abs() < 1e-5 && out_solo_l[1].abs() < 1e-6,
            "left solo output: {:?}",
            out_solo_l
        );

        // 2. Remove the WAV file after enabling Solo; verify snapshot reload would fail (-101),
        // then Clear Solo with conv_snapshot = null -> restores [-0.125, -0.125] with IR intact.
        std::fs::remove_file(&ir_path).unwrap();
        let mut missing_snap: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                nsp_convolution_snapshot_create(&enabled_conv, 12, &mut max_taps, &mut missing_snap)
            },
            crate::convolution::ERR_FILE_IO
        );
        assert!(missing_snap.is_null());

        let mut prep_clear_removed: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                nsp_pipeline_prepare_output_reload(
                    p,
                    &base_dsp,
                    std::ptr::null(),
                    &mut prep_clear_removed,
                )
            },
            0
        );
        assert_eq!(
            unsafe { nsp_pipeline_commit_output_reload(prep_clear_removed) },
            0
        );
        let out_after_remove_clear = push_and_wait(6);
        assert!(
            (out_after_remove_clear[0] - (-0.125)).abs() < 1e-5
                && (out_after_remove_clear[1] - (-0.125)).abs() < 1e-5,
            "clear after removing WAV must restore mask and preserve IR: {:?}",
            out_after_remove_clear
        );

        // 3. Re-enable Right Solo, replace the WAV on disk with a different IR (+0.5 tap),
        // and Clear Solo with conv_snapshot = null -> must restore [-0.125, -0.125], NOT +0.0625.
        let solo_r_dsp = crate::output_processing::Config {
            mute_mask: 0xFFDu32,
            ..base_dsp
        };
        let mut prep_solo_r: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                nsp_pipeline_prepare_output_reload(
                    p,
                    &solo_r_dsp,
                    std::ptr::null(),
                    &mut prep_solo_r,
                )
            },
            0
        );
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(prep_solo_r) }, 0);
        let out_solo_r = push_and_wait(6);
        assert!(
            out_solo_r[0].abs() < 1e-6 && (out_solo_r[1] - (-0.125)).abs() < 1e-5,
            "right solo output: {:?}",
            out_solo_r
        );

        write_wav(&ir_path, 0.5);
        let mut prep_clear_replaced: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                nsp_pipeline_prepare_output_reload(
                    p,
                    &base_dsp,
                    std::ptr::null(),
                    &mut prep_clear_replaced,
                )
            },
            0
        );
        assert_eq!(
            unsafe { nsp_pipeline_commit_output_reload(prep_clear_replaced) },
            0
        );
        let out_after_replace_clear = push_and_wait(6);
        assert!(
            (out_after_replace_clear[0] - (-0.125)).abs() < 1e-5
                && (out_after_replace_clear[1] - (-0.125)).abs() < 1e-5,
            "clear after replacing WAV must restore mask and not alter loaded IR: {:?}",
            out_after_replace_clear
        );

        // 4. Persistent legacy preset without IR passes an explicit disabled snapshot -> dry [+0.125, +0.125].
        let disabled_conv = NativeConvolutionConfig {
            size: std::mem::size_of::<NativeConvolutionConfig>() as u32,
            version: CONVOLUTION_CONFIG_ABI_VERSION,
            enabled: 0,
            channel_file_count: 0,
            gain_db: 0.0,
            global_file: std::ptr::null(),
            channel_files: std::ptr::null(),
        };
        let mut bypass_snap: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                nsp_convolution_snapshot_create(&disabled_conv, 12, &mut max_taps, &mut bypass_snap)
            },
            0
        );
        let mut prep_bypass: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                nsp_pipeline_prepare_output_reload(p, &base_dsp, bypass_snap, &mut prep_bypass)
            },
            0
        );
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(prep_bypass) }, 0);
        unsafe { nsp_convolution_snapshot_destroy(bypass_snap) };
        let out_bypassed = push_and_wait(6);
        assert!(
            (out_bypassed[0] - 0.125).abs() < 1e-5 && (out_bypassed[1] - 0.125).abs() < 1e-5,
            "persistent legacy preset bypass must clear loaded IR to dry output: {:?}",
            out_bypassed
        );

        let _ = std::fs::remove_file(&ir_path);
        let mut report = [0u8; 256];
        let _ = unsafe { nsp_pipeline_finish(p, report.as_mut_ptr(), report.len()) };
        unsafe { nsp_pipeline_destroy(p) };
    }

    #[test]
    fn running_pipeline_test_signal_with_ir_eq_bypass_and_failed_ir_reload() {
        use std::ffi::CString;

        struct CaptureState {
            blocks: AtomicUsize,
            ch_peaks: Mutex<[f32; 2]>,
            lr_last: Mutex<[f32; 2]>,
        }
        unsafe extern "C" fn capture_publish(
            ctx: *mut c_void,
            _first: u64,
            samples: *const f32,
            frames: u32,
            channels: u32,
            _tail: u32,
            token: *mut c_void,
            release: crate::output_pool::Release,
        ) -> i32 {
            let state = unsafe { &*(ctx as *const CaptureState) };
            let slice = unsafe { slice::from_raw_parts(samples, (frames * channels) as usize) };
            if frames > 0 && channels >= 2 {
                let mut peaks = [0.0_f32; 2];
                for f in 0..(frames as usize) {
                    let base = f * (channels as usize);
                    peaks[0] = peaks[0].max(slice[base].abs());
                    peaks[1] = peaks[1].max(slice[base + 1].abs());
                }
                *state.ch_peaks.lock().unwrap() = peaks;
                let last = (frames as usize - 1) * (channels as usize);
                *state.lr_last.lock().unwrap() = [slice[last], slice[last + 1]];
            }
            state.blocks.fetch_add(1, Ordering::Release);
            if !token.is_null() {
                unsafe { release(token) };
            }
            0
        }

        let write_wav = |path: &std::path::Path, tap: f32| {
            let data_size = 4u32;
            let mut wav = Vec::with_capacity(44 + data_size as usize);
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + data_size).to_le_bytes());
            wav.extend_from_slice(b"WAVE");
            wav.extend_from_slice(b"fmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&3u16.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&48_000u32.to_le_bytes());
            wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
            wav.extend_from_slice(&4u16.to_le_bytes());
            wav.extend_from_slice(&32u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&data_size.to_le_bytes());
            wav.extend_from_slice(&tap.to_le_bytes());
            std::fs::write(path, wav).unwrap();
        };

        let make_stereo_bed_packet = |value: f32| {
            let mut bytes = Vec::with_capacity(2 * (32 + 480 * 4));
            for (ch, &bed_type) in BED_TYPES.iter().enumerate().take(2) {
                for field in [(ch + 1) as u32, 480, bed_type, 0] {
                    bytes.extend(field.to_le_bytes());
                }
                for field in [0.0f32, 0.0, 0.0, 1.0] {
                    bytes.extend(field.to_le_bytes());
                }
            }
            for _ in 0..2usize {
                for _ in 0..480 {
                    bytes.extend(value.to_le_bytes());
                }
            }
            bytes
        };

        let pid = std::process::id();
        let ir_path = std::env::temp_dir().join(format!("nsp_test_signal_ir_{pid}.wav"));
        let missing_path = std::env::temp_dir().join(format!("nsp_test_signal_missing_{pid}.wav"));
        let _ = std::fs::remove_file(&missing_path);
        write_wav(&ir_path, -0.5);

        let p0 = unsafe {
            nsp_pipeline_create_live(480, 16, 714, 0, 1.0, std::ptr::null(), c"".as_ptr(), 0)
        };
        let p_bad = unsafe {
            nsp_pipeline_create_live(480, 16, 714, 0, 1.0, std::ptr::null(), c"".as_ptr(), 0)
        };
        assert!(!p0.is_null() && !p_bad.is_null());

        let cap = Box::new(CaptureState {
            blocks: AtomicUsize::new(0),
            ch_peaks: Mutex::new([0.0; 2]),
            lr_last: Mutex::new([0.0; 2]),
        });
        let base_dsp = crate::output_processing::Config {
            channels: 12,
            sample_rate: 48_000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            ..crate::output_processing::Config::default()
        };
        assert_eq!(
            unsafe {
                nsp_pipeline_set_native_pool_output(
                    p0,
                    &base_dsp,
                    Some(capture_publish),
                    (&*cap as *const CaptureState) as *mut c_void,
                )
            },
            0
        );

        let c_ir = CString::new(ir_path.to_str().unwrap()).unwrap();
        let conv_cfg = NativeConvolutionConfig {
            size: std::mem::size_of::<NativeConvolutionConfig>() as u32,
            version: CONVOLUTION_CONFIG_ABI_VERSION,
            enabled: 1,
            channel_file_count: 0,
            gain_db: 0.0,
            global_file: c_ir.as_ptr(),
            channel_files: std::ptr::null(),
        };
        let mut max_taps = 0u32;
        let mut snap: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { nsp_convolution_snapshot_create(&conv_cfg, 12, &mut max_taps, &mut snap) },
            0
        );
        let mut prep: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { nsp_pipeline_prepare_output_reload(p0, &base_dsp, snap, &mut prep) },
            0
        );
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(prep) }, 0);
        unsafe { nsp_convolution_snapshot_destroy(snap) };

        let silent_pkt = make_stereo_bed_packet(0.0);
        let dry_pkt = make_stereo_bed_packet(0.125);
        let mut seq = 0u64;
        let mut push_and_wait = |pkt: &[u8], count: usize| {
            let target = cap.blocks.load(Ordering::Acquire) + count;
            for _ in 0..count {
                assert_eq!(
                    unsafe { nsp_pipeline_submit(p0, seq, 2, pkt.as_ptr(), pkt.len()) },
                    0
                );
                seq += 1;
            }
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while cap.blocks.load(Ordering::Acquire) < target {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for pipeline blocks"
                );
                thread::sleep(std::time::Duration::from_millis(2));
            }
            (*cap.ch_peaks.lock().unwrap(), *cap.lr_last.lock().unwrap())
        };

        // Warm writer thread and confirm -0.5 IR is active on bed audio.
        let (_, warm_last) = push_and_wait(&dry_pkt, 4);
        assert!((warm_last[0] - (-0.0625)).abs() < 1e-5);

        // 1) Start 1 kHz -20 dBFS sine test tone on ch 0 with loaded -0.5 IR.
        let sine_cfg = crate::output_processing::TestSignalConfig {
            active: 1,
            waveform: crate::output_processing::TEST_SIGNAL_WAVEFORM_SINE,
            channel: 0,
            frequency_hz: 1000.0,
            level_dbfs: -20.0,
            ..crate::output_processing::TestSignalConfig::default()
        };
        assert_eq!(unsafe { nsp_pipeline_set_test_signal(p0, &sine_cfg) }, 0);
        let (tone_peaks, _) = push_and_wait(&silent_pkt, 6);
        assert!(
            (tone_peaks[0] - 0.05).abs() < 0.008 && tone_peaks[1] < 1e-5,
            "convolved -20 dBFS sine through -0.5 IR should peak near 0.05 on ch 0 only: {:?}",
            tone_peaks
        );

        // 2) Change EQ (+6 dB peak at 1 kHz) live while tone is playing (preserving loaded IR).
        let mut eq_dsp = base_dsp;
        eq_dsp.eq_enabled = 1;
        eq_dsp.eq_global_count = 1;
        eq_dsp.eq_global_bands[0] = crate::output_processing::EqBand {
            enabled: 1,
            filter_type: crate::output_processing::EQ_FILTER_PK,
            frequency_hz: 1000.0,
            gain_db: 6.0,
            q: 1.0,
        };
        let mut prep_eq: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                nsp_pipeline_prepare_output_reload(p0, &eq_dsp, std::ptr::null(), &mut prep_eq)
            },
            0
        );
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(prep_eq) }, 0);
        let (eq_peaks, _) = push_and_wait(&silent_pkt, 6);
        assert!(
            eq_peaks[0] > tone_peaks[0] * 1.7 && eq_peaks[1] < 1e-5,
            "live +6 dB EQ while playing must boost convolved tone: before={:?}, after={:?}",
            tone_peaks,
            eq_peaks
        );

        // 3) Failed IR reload (missing WAV -> -101, and second-pipeline prepare failure with bypass=1)
        //    must not partially update p0 or stop the playing tone.
        let c_missing = CString::new(missing_path.to_str().unwrap()).unwrap();
        let bad_conv = NativeConvolutionConfig {
            size: std::mem::size_of::<NativeConvolutionConfig>() as u32,
            version: CONVOLUTION_CONFIG_ABI_VERSION,
            enabled: 1,
            channel_file_count: 0,
            gain_db: 0.0,
            global_file: c_missing.as_ptr(),
            channel_files: std::ptr::null(),
        };
        let mut bad_snap: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe { nsp_convolution_snapshot_create(&bad_conv, 12, &mut max_taps, &mut bad_snap) },
            -101
        );
        assert!(bad_snap.is_null());

        let mut bypass_dsp = eq_dsp;
        bypass_dsp.bypass = 1;
        let mut prep_p0: *mut c_void = std::ptr::null_mut();
        let mut prep_pbad: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                nsp_pipeline_prepare_output_reload(p0, &bypass_dsp, std::ptr::null(), &mut prep_p0)
            },
            0
        );
        assert_ne!(
            unsafe {
                nsp_pipeline_prepare_output_reload(
                    p_bad,
                    &bypass_dsp,
                    std::ptr::null(),
                    &mut prep_pbad,
                )
            },
            0
        );
        unsafe { nsp_pipeline_discard_output_reload(prep_p0) };

        let (after_fail_peaks, _) = push_and_wait(&silent_pkt, 4);
        assert!(
            after_fail_peaks[0] > 0.08 && after_fail_peaks[1] < 1e-5,
            "failed/discarded IR+bypass reload must leave tone playing and EQ+IR untouched: {:?}",
            after_fail_peaks
        );

        // 4) Explicit Stop via nsp_pipeline_set_test_signal(active=0) silences tone cleanly.
        let stop_cfg = crate::output_processing::TestSignalConfig::default();
        assert_eq!(unsafe { nsp_pipeline_set_test_signal(p0, &stop_cfg) }, 0);
        let (stopped_peaks, _) = push_and_wait(&silent_pkt, 6);
        assert!(
            stopped_peaks[0] < 1e-5 && stopped_peaks[1] < 1e-5,
            "explicit stop must silence test tone with loaded IR: {:?}",
            stopped_peaks
        );

        // 5) Restart tone, then commit bypass=1 -> tone stops cleanly and dry program passes bit-exact.
        assert_eq!(unsafe { nsp_pipeline_set_test_signal(p0, &sine_cfg) }, 0);
        let (restarted_peaks, _) = push_and_wait(&silent_pkt, 6);
        assert!(restarted_peaks[0] > 0.08);

        let mut prep_bypass: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                nsp_pipeline_prepare_output_reload(
                    p0,
                    &bypass_dsp,
                    std::ptr::null(),
                    &mut prep_bypass,
                )
            },
            0
        );
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(prep_bypass) }, 0);
        let (bypass_silent_peaks, _) = push_and_wait(&silent_pkt, 6);
        assert!(
            bypass_silent_peaks[0] < 1e-5 && bypass_silent_peaks[1] < 1e-5,
            "committed bypass=1 must stop tone without leaking generated signal: {:?}",
            bypass_silent_peaks
        );
        let (_, bypass_dry_last) = push_and_wait(&dry_pkt, 2);
        assert!(
            (bypass_dry_last[0] - 0.125).abs() < 1e-6 && (bypass_dry_last[1] - 0.125).abs() < 1e-6,
            "committed bypass=1 must pass dry program audio bit-exact: {:?}",
            bypass_dry_last
        );

        let _ = std::fs::remove_file(&ir_path);
        let mut report = [0u8; 256];
        let _ = unsafe { nsp_pipeline_finish(p0, report.as_mut_ptr(), report.len()) };
        unsafe { nsp_pipeline_destroy(p0) };
        unsafe { nsp_pipeline_destroy(p_bad) };
    }

    #[test]
    fn lsac_backend_resets_stage_only_on_full_discontinuities() {
        let taps = 1024usize;
        let peak_tap = 600usize;
        let filter_path =
            std::env::temp_dir().join(format!("nsp_croksor_lsac_reset_{}.nbf", std::process::id()));
        let mut nbf = Vec::with_capacity(24 + 24 * taps * 4);
        nbf.extend_from_slice(b"NSPNBF01");
        nbf.extend_from_slice(&48000u32.to_le_bytes());
        nbf.extend_from_slice(&12u32.to_le_bytes());
        nbf.extend_from_slice(&(taps as u32).to_le_bytes());
        nbf.extend_from_slice(&0u32.to_le_bytes());
        for k in 0..24 {
            for t in 0..taps {
                // FL (c=0) -> Left (k=0), FR (c=1) -> Right (k=13) at unity gain with 600-sample delay.
                let sample = if t == peak_tap && (k == 0 || k == 13) {
                    1.0f32
                } else {
                    0.0f32
                };
                nbf.extend_from_slice(&sample.to_le_bytes());
            }
        }
        std::fs::write(&filter_path, nbf).unwrap();
        let filter_str = filter_path.to_str().unwrap();

        let make_single_channel_packet = |bed_index: usize, ident: u32, sample: f32| {
            let mut bytes = Vec::with_capacity(32 + 480 * 4);
            for field in [ident, 480, BED_TYPES[bed_index], 5] {
                bytes.extend(field.to_le_bytes());
            }
            for field in [0.0f32, 0.0, 0.0, 1.0] {
                bytes.extend(field.to_le_bytes());
            }
            for _ in 0..480 {
                bytes.extend(sample.to_le_bytes());
            }
            bytes
        };

        let make_sine_channel_packet = |bed_index: usize, ident: u32, freq: f64, amp: f64| {
            let mut bytes = Vec::with_capacity(32 + 480 * 4);
            for field in [ident, 480, BED_TYPES[bed_index], 5] {
                bytes.extend(field.to_le_bytes());
            }
            for field in [0.0f32, 0.0, 0.0, 1.0] {
                bytes.extend(field.to_le_bytes());
            }
            for i in 0..480 {
                let s =
                    (amp * (2.0 * std::f64::consts::PI * freq * i as f64 / 48_000.0).sin()) as f32;
                bytes.extend(s.to_le_bytes());
            }
            bytes
        };

        // 1. Single-source sequence gap resets Stage (with and without VirtualBass),
        //    while an error on a gap does not reset Stage.
        for (bass, amount, highpass) in [(false, 0.0, 0.0), (true, 0.35, 130.0)] {
            let engine =
                Engine::new_layout_with_storage(480, 48000, false, false, false, 1.0, 714, true)
                    .unwrap();
            let mut backend = lsac_backend(
                Backend::Roar(RoarMode::Olr(engine)),
                filter_str,
                480,
                bass,
                amount,
                highpass,
            )
            .unwrap();
            let control = telemetry::Control::objects(false);
            let mut producer = control.producer();
            let mut stereo = vec![0.0_f32; 480 * 2];

            let loud_fl = make_sine_channel_packet(0, 1, 440.0, 0.5);
            let silent_fl = make_single_channel_packet(0, 1, 0.0);
            let nan_fl = make_single_channel_packet(0, 1, f32::NAN);

            for seq in 0u64..4 {
                backend
                    .process_into(seq, 1, &loud_fl, &mut producer, &mut stereo)
                    .unwrap();
            }
            // Skip seq 4 -> seq 5 with silence: Stage must reset, leaking no FIR/VirtualBass tail.
            backend
                .process_into(5, 1, &silent_fl, &mut producer, &mut stereo)
                .unwrap();
            assert!(
                stereo.iter().all(|&s| s == 0.0),
                "stale tail leaked across single-source sequence gap (bass={bass})"
            );

            // Drive loud audio again, then fail on a sequence gap with NaN PCM.
            for seq in 6u64..10 {
                backend
                    .process_into(seq, 1, &loud_fl, &mut producer, &mut stereo)
                    .unwrap();
            }
            assert!(
                backend
                    .process_into(11, 1, &nan_fl, &mut producer, &mut stereo)
                    .is_err()
            );
            // Next consecutive valid silent block (seq 10) must still emit the natural tail.
            backend
                .process_into(10, 1, &silent_fl, &mut producer, &mut stereo)
                .unwrap();
            let tail_peak = stereo.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
            assert!(
                tail_peak > 0.1,
                "failed gap unexpectedly reset Stage (bass={bass}, tail_peak={tail_peak})"
            );
        }

        // 2. Unified Backend::Lsac: sole-source lease switch & all-lane discontinuities reset,
        //    while empty blocks and partial-lane discontinuities leave continuous lanes untouched.
        let make_packet =
            |lane: usize, seq: u64, data: &[u8], lease: u64, discontinuity: bool| Packet {
                lane,
                seq,
                count: 1,
                data: data.to_vec(),
                received: Instant::now(),
                capture_ns: 0,
                source_lease: lease,
                discontinuity,
                upmix_ticket: None,
                upmix_eligible: false,
            };

        let make_impulse_channel_packet = |bed_index: usize, ident: u32, amp: f32| {
            let mut bytes = Vec::with_capacity(32 + 480 * 4);
            for field in [ident, 480, BED_TYPES[bed_index], 5] {
                bytes.extend(field.to_le_bytes());
            }
            for field in [0.0f32, 0.0, 0.0, 1.0] {
                bytes.extend(field.to_le_bytes());
            }
            for i in 0..480 {
                let s = if i == 0 { amp } else { 0.0 };
                bytes.extend(s.to_le_bytes());
            }
            bytes
        };

        let fl_loud = make_single_channel_packet(0, 1, 0.5);
        let fl_impulse = make_impulse_channel_packet(0, 1, 1.0);
        let fl_silent = make_single_channel_packet(0, 1, 0.0);
        let fr_loud = make_single_channel_packet(1, 2, 0.4);
        let fr_silent = make_single_channel_packet(1, 2, 0.0);

        for compact in [false, true] {
            let mut engine = Engine::new_layout_with_storage(
                480, 48000, false, false, false, 1.0, 714, !compact,
            )
            .unwrap();
            if compact {
                let (_expansion, prepared) = Expansion::new(480);
                engine
                    .enable_compact(prepared, Arc::new(AtomicU64::new(0)))
                    .unwrap();
            } else {
                engine.enable_unified();
            }
            let mut backend = lsac_backend(
                Backend::Roar(RoarMode::Olr(engine)),
                filter_str,
                480,
                false,
                0.0,
                0.0,
            )
            .unwrap();
            let control = telemetry::Control::objects(false);
            let mut producer = control.producer();
            let mut stereo = vec![0.0_f32; 480 * 2];

            // 2a. Sole-source lease switch (lane 0 lease 1 -> 2) resets Stage.
            for seq in 0u64..4 {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, seq, &fl_loud, 1, false));
                backend
                    .process_unified(seq, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
            }
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, 4, &fl_silent, 2, false));
                backend
                    .process_unified(4, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
                assert!(
                    stereo.iter().all(|&s| s == 0.0),
                    "sole-source lease switch leaked FIR tail (compact={compact})"
                );
            }

            // 2b. Empty block (no packets, consecutive seq) preserves natural FIR tail.
            for seq in 5u64..9 {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, seq, &fl_loud, 2, false));
                backend
                    .process_unified(seq, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
            }
            {
                let packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                backend
                    .process_unified(9, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
                let tail_peak = stereo.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
                assert!(
                    tail_peak > 0.4,
                    "empty block truncated natural FIR tail (compact={compact}, tail_peak={tail_peak})"
                );
            }

            // 2c. Partial-lane discontinuity: lane 0 steady FL=0.5, lane 1 discontinuous FR=0.0.
            //     Stage must NOT reset, keeping Left steady at 0.5 without clicks.
            for seq in 10u64..14 {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, seq, &fl_loud, 2, false));
                packets[1] = Some(make_packet(1, seq, &fr_loud, 1, false));
                backend
                    .process_unified(seq, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
            }
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, 14, &fl_loud, 2, false));
                packets[1] = Some(make_packet(1, 14, &fr_silent, 2, false));
                backend
                    .process_unified(14, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
                for frame in 0..480 {
                    assert!(
                        (stereo[frame * 2] - 0.5).abs() < 1e-4,
                        "partial-lane discontinuity disturbed continuous lane 0 at frame {frame} (compact={compact}): {}",
                        stereo[frame * 2]
                    );
                }
            }

            // 2d. All-lane discontinuity: both lane 0 and lane 1 discontinuous -> Stage resets.
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, 15, &fl_silent, 3, false));
                packets[1] = Some(make_packet(1, 15, &fr_silent, 3, false));
                backend
                    .process_unified(15, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
                assert!(
                    stereo.iter().all(|&s| s == 0.0),
                    "all-lane discontinuity leaked FIR tail (compact={compact})"
                );
            }

            // 2e. Sparse-batch partial discontinuity: lane 0 sends an impulse with a 600-frame
            //     FIR delay while lane 1 sends silence; on the next consecutive tick lane 0 is
            //     omitted and only lane 1's lease changes. Stage must retain state so lane 0's
            //     delayed impulse still arrives at offset 120, and lane 0 can resume on lease 3.
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, 16, &fl_impulse, 3, false));
                packets[1] = Some(make_packet(1, 16, &fr_silent, 3, false));
                backend
                    .process_unified(16, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
                assert!(
                    stereo.iter().all(|&s| s.abs() < 1e-6),
                    "impulse arrived prematurely before 600-frame delay (compact={compact})"
                );
            }
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[1] = Some(make_packet(1, 17, &fr_silent, 4, false));
                backend
                    .process_unified(17, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
                assert!(
                    (stereo[120 * 2] - 1.0).abs() < 1e-4,
                    "sparse-batch lease change on lane 1 erased lane 0 delayed impulse at offset 120 (compact={compact}): got {}",
                    stereo[120 * 2]
                );
                for frame in 0..480 {
                    if frame != 120 {
                        assert!(
                            stereo[frame * 2].abs() < 1e-4,
                            "unexpected left sample at frame {frame} (compact={compact}): {}",
                            stereo[frame * 2]
                        );
                    }
                    assert!(
                        stereo[frame * 2 + 1].abs() < 1e-4,
                        "unexpected right sample at frame {frame} (compact={compact}): {}",
                        stereo[frame * 2 + 1]
                    );
                }
            }
            // Lane 0 resumes on its original lease 3 without discontinuity.
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, 18, &fl_impulse, 3, false));
                packets[1] = Some(make_packet(1, 18, &fr_silent, 4, false));
                backend
                    .process_unified(18, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
            }
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, 19, &fl_silent, 3, false));
                packets[1] = Some(make_packet(1, 19, &fr_silent, 4, false));
                backend
                    .process_unified(19, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
                assert!(
                    (stereo[120 * 2] - 1.0).abs() < 1e-4,
                    "resumed lane 0 impulse at offset 120 was lost (compact={compact}): got {}",
                    stereo[120 * 2]
                );
            }

            // 2f. Genuine bus gap on a sparse batch still resets Stage and re-anchors active lanes
            //     so a subsequent sole-source lease replacement on lane 1 also resets Stage.
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, 20, &fl_impulse, 3, false));
                packets[1] = Some(make_packet(1, 20, &fr_silent, 4, false));
                backend
                    .process_unified(20, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
            }
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[1] = Some(make_packet(1, 22, &fr_silent, 4, false));
                backend
                    .process_unified(22, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
                assert!(
                    stereo.iter().all(|&s| s == 0.0),
                    "genuine bus gap on sparse batch leaked FIR tail (compact={compact})"
                );
            }
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[1] = Some(make_packet(1, 23, &fr_loud, 4, false));
                backend
                    .process_unified(23, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
            }
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[1] = Some(make_packet(1, 24, &fr_silent, 5, false));
                backend
                    .process_unified(24, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
                assert!(
                    stereo.iter().all(|&s| s == 0.0),
                    "sole-source lease replacement after bus gap leaked FIR tail (compact={compact})"
                );
            }

            // 2g. Retired/fully-drained lane expiry: feed lanes 0 and 1 together, retire lane 1,
            //     keep lane 0 running alone for many blocks beyond the 1023-frame FIR tail, then
            //     feed a new impulse to lane 0 and change its lease on the next consecutive block.
            //     Lane 1 must have expired so Stage resets and no impulse leaks at offset 120.
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, 25, &fl_loud, 4, false));
                packets[1] = Some(make_packet(1, 25, &fr_loud, 5, false));
                backend
                    .process_unified(25, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
            }
            for seq in 26u64..32 {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, seq, &fl_silent, 4, false));
                backend
                    .process_unified(seq, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
            }
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, 32, &fl_impulse, 4, false));
                backend
                    .process_unified(32, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
                assert!(
                    stereo.iter().all(|&s| s.abs() < 1e-6),
                    "impulse arrived prematurely before 600-frame delay (compact={compact})"
                );
            }
            {
                let mut packets: [Option<Packet>; crate::unified_input::LANES] =
                    std::array::from_fn(|_| None);
                packets[0] = Some(make_packet(0, 33, &fl_silent, 5, false));
                backend
                    .process_unified(33, &packets, &mut producer, &mut stereo, None)
                    .unwrap();
                assert!(
                    stereo.iter().all(|&s| s == 0.0),
                    "retired lane 1 prevented Stage reset on lane 0 lease change; impulse leaked at offset 120 (compact={compact}): {}",
                    stereo[120 * 2]
                );
            }
        }

        let _ = std::fs::remove_file(filter_path);
    }

    #[test]
    fn t_g8_zero_allocations_across_submit_worker_writer_and_release() {
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        use std::time::Duration;

        fn make_object_churn_packet(step: usize) -> (usize, Vec<u8>) {
            // Rotate between bed-only and 1..=4 dynamic objects with varying IDs and coordinates.
            let dyn_count = step % 5;
            let total_sources = 1 + dyn_count;
            let mut bytes = Vec::with_capacity(total_sources * (32 + 480 * 4));
            // Bed source (FL).
            for field in [1u32, 480, BED_TYPES[0], 0] {
                bytes.extend(field.to_le_bytes());
            }
            for field in [0.0f32, 0.0, 0.0, 1.0] {
                bytes.extend(field.to_le_bytes());
            }
            for _ in 0..480 {
                bytes.extend(0.125f32.to_le_bytes());
            }
            // Dynamic object sources with churning IDs and positions.
            for idx in 0..dyn_count {
                let id = 100 + ((step + idx) % 8) as u32;
                let angle = ((step + idx) as f32) * 0.35;
                for field in [id, 480, 1u32, 0] {
                    bytes.extend(field.to_le_bytes());
                }
                for field in [angle.cos(), angle.sin(), 0.25, 0.5] {
                    bytes.extend(field.to_le_bytes());
                }
                for _ in 0..480 {
                    bytes.extend(0.0625f32.to_le_bytes());
                }
            }
            (total_sources, bytes)
        }

        // Pre-build object-churn packets before entering the measured RT session.
        let variants: Vec<(usize, Vec<u8>)> = (0..10).map(make_object_churn_packet).collect();

        // Phase 1: 1,200 blocks through submit_packet -> worker -> writer -> release
        // with object churn and lossless steady-state pacing so >= 1,000 blocks are
        // accepted, published, and drained with zero allocations/deallocations.
        struct ConsumerCtx {
            leases: Arc<RingQueue<(usize, crate::output_pool::Release)>>,
            published: AtomicUsize,
            expected_first: AtomicU64,
            timestamp_mismatch: AtomicBool,
            reject: AtomicBool,
            rejected: AtomicBool,
        }

        unsafe extern "C" fn passthrough_process(
            _: *mut c_void,
            op: u32,
            _: *mut f32,
            _: u32,
            _: u32,
            frames: *mut u32,
        ) -> i32 {
            if op != 0 {
                unsafe { *frames = 0 };
            }
            0
        }

        unsafe extern "C" fn ring_publish(
            ctx: *mut c_void,
            first: u64,
            _: *const f32,
            frames: u32,
            _: u32,
            _: u32,
            token: *mut c_void,
            release: crate::output_pool::Release,
        ) -> i32 {
            let state = unsafe { &*ctx.cast::<ConsumerCtx>() };
            if state.reject.load(Ordering::Acquire) {
                state.rejected.store(true, Ordering::Release);
                return -1;
            }
            let expected = state
                .expected_first
                .fetch_add(u64::from(frames), Ordering::AcqRel);
            if first != expected {
                state.timestamp_mismatch.store(true, Ordering::Release);
            }
            state.published.fetch_add(1, Ordering::AcqRel);
            let mut item = (token as usize, release);
            loop {
                match state.leases.try_push(item) {
                    Ok(()) => return 0,
                    Err(TryPushError::Full(returned)) => {
                        item = returned;
                        std::hint::spin_loop();
                    }
                    Err(TryPushError::Closed(_)) => return -1,
                }
            }
        }

        fn create_compact_g8_pipeline(capacity: usize, rt_session_id: u64) -> Box<Pipeline> {
            let mut engine =
                Engine::new_layout_with_storage(480, 48000, false, false, false, 1.0, 714, false)
                    .unwrap();
            let (expansion, prepared) = Expansion::new(480);
            engine
                .enable_compact(prepared, Arc::new(AtomicU64::new(0)))
                .unwrap();
            crate::rt_alloc::set_next_pipeline_session(rt_session_id);
            let mut pipeline = Box::new(
                Pipeline::with_recording(
                    480,
                    capacity,
                    false,
                    1.0,
                    "",
                    Backend::Roar(RoarMode::Olr(engine)),
                    false,
                    false,
                )
                .unwrap(),
            );
            pipeline.expansion = Some(expansion);
            pipeline
        }

        const BLOCKS: usize = 1_200;
        let leases = Arc::new(RingQueue::new(64));
        let released_counter = Arc::new(AtomicUsize::new(0));
        let ctx = Box::new(ConsumerCtx {
            leases: Arc::clone(&leases),
            published: AtomicUsize::new(0),
            expected_first: AtomicU64::new(0),
            timestamp_mismatch: AtomicBool::new(false),
            reject: AtomicBool::new(false),
            rejected: AtomicBool::new(false),
        });
        let raw_ctx = std::ptr::from_ref(ctx.as_ref()).cast_mut().cast::<c_void>();

        let session_id = crate::rt_alloc::reserve_session_id();
        let mut pipeline = create_compact_g8_pipeline(16, session_id);
        let p_ptr = std::ptr::from_mut(pipeline.as_mut()).cast::<c_void>();
        assert_eq!(
            unsafe {
                nsp_pipeline_set_pool_output(
                    p_ptr,
                    Some(passthrough_process),
                    Some(ring_publish),
                    raw_ctx,
                )
            },
            0
        );

        let consumer_leases = Arc::clone(&leases);
        let consumer_released = Arc::clone(&released_counter);
        let consumer = std::thread::spawn(move || {
            let mut drained = 0usize;
            loop {
                match consumer_leases.try_pop() {
                    Ok((token, release)) => {
                        unsafe { release(token as *mut c_void) };
                        drained += 1;
                        consumer_released.fetch_add(1, Ordering::Release);
                    }
                    Err(TryPopError::Empty) => std::thread::yield_now(),
                    Err(TryPopError::Closed) => break,
                }
            }
            drained
        });

        // Start the global RT allocation/deallocation session after pipeline &
        // thread creation so only steady-state RT paths are measured.
        let session = crate::rt_alloc::Session::start_for(session_id);
        let mut accepted = 0usize;
        let mut submit_rejected = 0usize;
        {
            let _submit_guard = crate::rt_alloc::RoleGuard::enter_session(
                crate::rt_alloc::Role::Submit,
                session_id,
            );
            for seq in 0..BLOCKS {
                let (count, ref payload) = variants[seq % variants.len()];
                // Keep in-flight count strictly below queue/pool capacity so the
                // representative steady-state workload completes without drops.
                while accepted.saturating_sub(released_counter.load(Ordering::Acquire)) >= 8 {
                    std::thread::yield_now();
                }
                let rc = unsafe {
                    nsp_pipeline_submit(
                        p_ptr,
                        seq as u64,
                        count as u32,
                        payload.as_ptr(),
                        payload.len(),
                    )
                };
                if rc == 0 {
                    accepted += 1;
                } else {
                    assert_eq!(rc, -2, "unexpected submit failure code {rc} at seq {seq}");
                    submit_rejected += 1;
                }
            }
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let published = ctx.published.load(Ordering::Acquire);
            let worker_drops = (pipeline.backpressure_drops.load(Ordering::Acquire) as usize)
                .saturating_sub(submit_rejected);
            if published + worker_drops >= accepted {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {accepted} accounted blocks (published={published}, worker_drops={worker_drops})"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        leases.close();
        let drained = consumer.join().unwrap();
        let published = ctx.published.load(Ordering::Acquire);
        let queue_dropped = pipeline.dropped.load(Ordering::Acquire) as usize;
        let worker_drops = (pipeline.backpressure_drops.load(Ordering::Acquire) as usize)
            .saturating_sub(submit_rejected);
        assert_eq!(accepted, BLOCKS);
        assert_eq!(submit_rejected, 0);
        assert_eq!(queue_dropped, 0);
        assert_eq!(worker_drops, 0);
        assert_eq!(published + worker_drops, accepted);
        assert_eq!(drained, published);
        assert!(
            published >= 1_000,
            "expected >= 1000 published blocks, got {published}"
        );
        assert!(!ctx.timestamp_mismatch.load(Ordering::Acquire));
        // Verify zero allocations and zero deallocations across all four RT roles
        // before teardown drops the pipeline and pool slab.
        session.assert_all_zero();
        drop(session);
        pipeline.finish();
        assert!(
            pipeline.report.contains(r#""passed":true"#),
            "{}",
            pipeline.report
        );
        drop(pipeline);
        drop(ctx);

        // Phase 2: Deterministic output-pool exhaustion / backpressure must remain
        // allocation-free across all RT roles, account for accepted/published/dropped/
        // drained blocks, preserve contiguous presentation timestamps, and report
        // passed:false on the lossy run.
        const BP_CAPACITY: usize = 4;
        const BP_POOL_SLOTS: usize = BP_CAPACITY + 1;
        const BP_BURST: usize = 32;
        const BP_RECOVERY: usize = 8;
        let bp_leases = Arc::new(RingQueue::new(64));
        let bp_released = Arc::new(AtomicUsize::new(0));
        let bp_held_count = Arc::new(AtomicUsize::new(0));
        let bp_release_held = Arc::new(AtomicBool::new(false));
        let bp_ctx = Box::new(ConsumerCtx {
            leases: Arc::clone(&bp_leases),
            published: AtomicUsize::new(0),
            expected_first: AtomicU64::new(0),
            timestamp_mismatch: AtomicBool::new(false),
            reject: AtomicBool::new(false),
            rejected: AtomicBool::new(false),
        });
        let raw_bp_ctx = std::ptr::from_ref(bp_ctx.as_ref())
            .cast_mut()
            .cast::<c_void>();
        let bp_session_id = crate::rt_alloc::reserve_session_id();
        let mut pipeline_bp = create_compact_g8_pipeline(BP_CAPACITY, bp_session_id);
        let bp_ptr = std::ptr::from_mut(pipeline_bp.as_mut()).cast::<c_void>();
        assert_eq!(
            unsafe {
                nsp_pipeline_set_pool_output(
                    bp_ptr,
                    Some(passthrough_process),
                    Some(ring_publish),
                    raw_bp_ctx,
                )
            },
            0
        );

        let bp_consumer_leases = Arc::clone(&bp_leases);
        let bp_consumer_released = Arc::clone(&bp_released);
        let bp_consumer_held = Arc::clone(&bp_held_count);
        let bp_consumer_release_flag = Arc::clone(&bp_release_held);
        let bp_consumer = std::thread::spawn(move || {
            let mut drained = 0usize;
            let mut held: [(usize, Option<crate::output_pool::Release>); BP_POOL_SLOTS] =
                [(0, None); BP_POOL_SLOTS];
            let mut held_len = 0usize;
            let mut held_released = false;
            loop {
                if !held_released
                    && held_len == BP_POOL_SLOTS
                    && bp_consumer_release_flag.load(Ordering::Acquire)
                {
                    for slot in held.iter_mut().take(held_len) {
                        if let Some(rel) = slot.1.take() {
                            unsafe { rel(slot.0 as *mut c_void) };
                            drained += 1;
                            bp_consumer_released.fetch_add(1, Ordering::Release);
                        }
                    }
                    held_len = 0;
                    held_released = true;
                }
                match bp_consumer_leases.try_pop() {
                    Ok((token, release)) => {
                        if !held_released && held_len < BP_POOL_SLOTS {
                            held[held_len] = (token, Some(release));
                            held_len += 1;
                            bp_consumer_held.store(held_len, Ordering::Release);
                        } else {
                            unsafe { release(token as *mut c_void) };
                            drained += 1;
                            bp_consumer_released.fetch_add(1, Ordering::Release);
                        }
                    }
                    Err(TryPopError::Empty) => std::thread::yield_now(),
                    Err(TryPopError::Closed) => break,
                }
            }
            for slot in held.iter_mut().take(held_len) {
                if let Some(rel) = slot.1.take() {
                    unsafe { rel(slot.0 as *mut c_void) };
                    drained += 1;
                    bp_consumer_released.fetch_add(1, Ordering::Release);
                }
            }
            drained
        });

        let session_bp = crate::rt_alloc::Session::start_for(bp_session_id);
        let mut bp_accepted = 0usize;
        let mut bp_seq = 0u64;
        // Saturate all BP_POOL_SLOTS output pool leases one-by-one.
        {
            let _submit_guard = crate::rt_alloc::RoleGuard::enter_session(
                crate::rt_alloc::Role::Submit,
                bp_session_id,
            );
            for _ in 0..BP_POOL_SLOTS {
                let (count, ref payload) = variants[(bp_seq as usize) % variants.len()];
                while bp_accepted > bp_ctx.published.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                assert_eq!(
                    unsafe {
                        nsp_pipeline_submit(
                            bp_ptr,
                            bp_seq,
                            count as u32,
                            payload.as_ptr(),
                            payload.len(),
                        )
                    },
                    0
                );
                bp_accepted += 1;
                bp_seq += 1;
            }
        }
        let bp_deadline = Instant::now() + Duration::from_secs(10);
        while bp_held_count.load(Ordering::Acquire) < BP_POOL_SLOTS {
            assert!(
                Instant::now() < bp_deadline,
                "timed out waiting for consumer to hold all {BP_POOL_SLOTS} pool leases"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        // Submit a burst while every output-pool slot is held so the worker
        // deterministically drops blocks under output-pool backpressure.
        {
            let _submit_guard = crate::rt_alloc::RoleGuard::enter_session(
                crate::rt_alloc::Role::Submit,
                bp_session_id,
            );
            for _ in 0..BP_BURST {
                let (count, ref payload) = variants[(bp_seq as usize) % variants.len()];
                while pipeline_bp.tx.as_ref().unwrap().len() > 0 {
                    std::thread::yield_now();
                }
                assert_eq!(
                    unsafe {
                        nsp_pipeline_submit(
                            bp_ptr,
                            bp_seq,
                            count as u32,
                            payload.as_ptr(),
                            payload.len(),
                        )
                    },
                    0
                );
                bp_accepted += 1;
                bp_seq += 1;
            }
        }
        while (pipeline_bp.backpressure_drops.load(Ordering::Acquire) as usize) < BP_BURST {
            assert!(
                Instant::now() < bp_deadline,
                "timed out waiting for {BP_BURST} worker backpressure drops (got {})",
                pipeline_bp.backpressure_drops.load(Ordering::Acquire)
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        // Release held leases and submit recovery blocks.
        bp_release_held.store(true, Ordering::Release);
        while bp_released.load(Ordering::Acquire) < BP_POOL_SLOTS {
            assert!(
                Instant::now() < bp_deadline,
                "timed out waiting for held leases to release"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        {
            let _submit_guard = crate::rt_alloc::RoleGuard::enter_session(
                crate::rt_alloc::Role::Submit,
                bp_session_id,
            );
            for _ in 0..BP_RECOVERY {
                let (count, ref payload) = variants[(bp_seq as usize) % variants.len()];
                while bp_accepted.saturating_sub(
                    bp_released.load(Ordering::Acquire)
                        + pipeline_bp.backpressure_drops.load(Ordering::Acquire) as usize,
                ) >= 2
                {
                    std::thread::yield_now();
                }
                assert_eq!(
                    unsafe {
                        nsp_pipeline_submit(
                            bp_ptr,
                            bp_seq,
                            count as u32,
                            payload.as_ptr(),
                            payload.len(),
                        )
                    },
                    0
                );
                bp_accepted += 1;
                bp_seq += 1;
            }
        }
        loop {
            let published_bp = bp_ctx.published.load(Ordering::Acquire);
            let drops_bp = pipeline_bp.backpressure_drops.load(Ordering::Acquire) as usize;
            if published_bp + drops_bp >= bp_accepted {
                break;
            }
            assert!(
                Instant::now() < bp_deadline,
                "timed out waiting for backpressure phase accounting (published={published_bp}, drops={drops_bp}, accepted={bp_accepted})"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        bp_leases.close();
        let bp_drained = bp_consumer.join().unwrap();
        let bp_published = bp_ctx.published.load(Ordering::Acquire);
        let bp_worker_drops = pipeline_bp.backpressure_drops.load(Ordering::Acquire) as usize;
        assert_eq!(pipeline_bp.dropped.load(Ordering::Acquire), 0);
        assert_eq!(bp_worker_drops, BP_BURST);
        assert_eq!(bp_published, BP_POOL_SLOTS + BP_RECOVERY);
        assert_eq!(bp_published + bp_worker_drops, bp_accepted);
        assert_eq!(bp_drained, bp_published);
        assert!(
            !bp_ctx.timestamp_mismatch.load(Ordering::Acquire),
            "presentation timestamps must stay contiguous across backpressure drops"
        );
        session_bp.assert_all_zero();
        drop(session_bp);
        pipeline_bp.finish();
        assert!(
            pipeline_bp.report.contains(r#""passed":false"#),
            "lossy run must not report passed:true: {}",
            pipeline_bp.report
        );
        assert!(
            pipeline_bp.report.contains(r#""error":null"#),
            "{}",
            pipeline_bp.report
        );
        drop(pipeline_bp);
        drop(bp_ctx);

        // Phase 3: Rejected publish must recycle the slab lease back to the pool
        // with zero allocations/deallocations and clean teardown.
        let reject_leases = Arc::new(RingQueue::new(8));
        let reject_ctx = Box::new(ConsumerCtx {
            leases: Arc::clone(&reject_leases),
            published: AtomicUsize::new(0),
            expected_first: AtomicU64::new(0),
            timestamp_mismatch: AtomicBool::new(false),
            reject: AtomicBool::new(true),
            rejected: AtomicBool::new(false),
        });
        let raw_reject_ctx = std::ptr::from_ref(reject_ctx.as_ref())
            .cast_mut()
            .cast::<c_void>();
        let reject_session_id = crate::rt_alloc::reserve_session_id();
        let mut pipeline2 = create_compact_g8_pipeline(4, reject_session_id);
        let p2_ptr = std::ptr::from_mut(pipeline2.as_mut()).cast::<c_void>();
        assert_eq!(
            unsafe {
                nsp_pipeline_set_pool_output(
                    p2_ptr,
                    Some(passthrough_process),
                    Some(ring_publish),
                    raw_reject_ctx,
                )
            },
            0
        );

        let session2 = crate::rt_alloc::Session::start_for(reject_session_id);
        {
            let _submit_guard = crate::rt_alloc::RoleGuard::enter_session(
                crate::rt_alloc::Role::Submit,
                reject_session_id,
            );
            let (count, ref payload) = variants[0];
            assert_eq!(
                unsafe {
                    nsp_pipeline_submit(p2_ptr, 0, count as u32, payload.as_ptr(), payload.len())
                },
                0
            );
        }
        // Let writer reject the block and recycle it before submitting a follow-up
        // block so the worker observes the closed output queue without allocating.
        let wait_deadline = Instant::now() + Duration::from_secs(5);
        while !reject_ctx.rejected.load(Ordering::Acquire) {
            assert!(
                Instant::now() < wait_deadline,
                "writer did not reject published block"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        {
            let _submit_guard = crate::rt_alloc::RoleGuard::enter_session(
                crate::rt_alloc::Role::Submit,
                reject_session_id,
            );
            let (count, ref payload) = variants[1];
            let rc = unsafe {
                nsp_pipeline_submit(p2_ptr, 1, count as u32, payload.as_ptr(), payload.len())
            };
            assert!(
                rc == 0 || rc == -1,
                "unexpected submit result after writer reject: {rc}"
            );
        }
        while pipeline2.failed.load(Ordering::Acquire) == 0 {
            assert!(
                Instant::now() < wait_deadline,
                "worker did not observe writer failure after rejected publish"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        session2.assert_all_zero();
        drop(session2);
        pipeline2.finish();
        assert!(
            pipeline2.report.contains("Pool publication rejected PCM"),
            "expected publish rejected error in report: {}",
            pipeline2.report
        );
    }

    #[test]
    fn pipeline_slow_writer_backpressure_drops_report_lossy_and_preserve_timestamps() {
        use std::time::Duration;

        struct SlowWriterCtx {
            timestamps: Mutex<Vec<(u64, u32, u32)>>,
        }

        unsafe extern "C" fn passthrough_process(
            _: *mut c_void,
            op: u32,
            _: *mut f32,
            _: u32,
            _: u32,
            frames: *mut u32,
        ) -> i32 {
            if op != 0 {
                unsafe { *frames = 0 };
            }
            0
        }

        unsafe extern "C" fn slow_publish(
            ctx: *mut c_void,
            first: u64,
            _: *const f32,
            frames: u32,
            _: u32,
            tail: u32,
            token: *mut c_void,
            release: crate::output_pool::Release,
        ) -> i32 {
            let state = unsafe { &*ctx.cast::<SlowWriterCtx>() };
            state.timestamps.lock().unwrap().push((first, frames, tail));
            std::thread::sleep(Duration::from_millis(6));
            unsafe { release(token) };
            0
        }

        let ctx = Box::new(SlowWriterCtx {
            timestamps: Mutex::new(Vec::new()),
        });
        let raw_ctx = std::ptr::from_ref(ctx.as_ref()).cast_mut().cast::<c_void>();
        let raw_p = unsafe {
            nsp_pipeline_create_live(480, 4, 714, 0, 1., std::ptr::null(), c"".as_ptr(), 0)
        };
        assert!(!raw_p.is_null());
        let mut pipeline = unsafe { Box::from_raw(raw_p.cast::<Pipeline>()) };
        let p_ptr = std::ptr::from_mut(pipeline.as_mut()).cast::<c_void>();
        assert_eq!(
            unsafe {
                nsp_pipeline_set_pool_output(
                    p_ptr,
                    Some(passthrough_process),
                    Some(slow_publish),
                    raw_ctx,
                )
            },
            0
        );

        const SUBMITTED: u64 = 32;
        let payload = make_bed_packet(0.125);
        for seq in 0..SUBMITTED {
            // Keep input queue empty before each submit so queueDropped stays 0
            // and drops occur specifically at the worker -> slow-writer boundary.
            while pipeline.tx.as_ref().unwrap().len() > 0 {
                std::thread::yield_now();
            }
            assert_eq!(
                unsafe { nsp_pipeline_submit(p_ptr, seq, 1, payload.as_ptr(), payload.len()) },
                0
            );
        }

        pipeline.finish();
        let queue_dropped = pipeline.dropped.load(Ordering::Acquire);
        let backpressure_drops = pipeline.backpressure_drops.load(Ordering::Acquire);
        assert_eq!(
            queue_dropped, 0,
            "expected worker-side backpressure drops with queueDropped == 0"
        );
        assert!(
            backpressure_drops > 0,
            "expected slow writer to trigger worker backpressure drops"
        );
        assert!(
            pipeline.report.contains(r#""passed":false"#),
            "lossy run must not report passed:true: {}",
            pipeline.report
        );
        assert!(
            pipeline.report.contains(r#""error":null"#),
            "{}",
            pipeline.report
        );
        assert!(
            pipeline
                .report
                .contains(&format!(r#""backpressureDrops":{backpressure_drops}"#)),
            "{}",
            pipeline.report
        );

        let timestamps = ctx.timestamps.lock().unwrap();
        let non_tail = timestamps.iter().filter(|&&(_, _, tail)| tail == 0).count() as u64;
        assert!(
            non_tail >= 2,
            "expected multiple blocks published around drops, got {non_tail}"
        );
        assert_eq!(
            non_tail + backpressure_drops,
            SUBMITTED,
            "accepted blocks must equal published + backpressure_drops"
        );
        let mut expected_first = 0u64;
        for &(first, frames, _tail) in timestamps.iter() {
            assert_eq!(
                first, expected_first,
                "presentation timestamp must remain contiguous across backpressure drops"
            );
            assert!(frames > 0);
            expected_first += u64::from(frames);
        }
        assert_eq!(expected_first, non_tail * 480);
    }
}
