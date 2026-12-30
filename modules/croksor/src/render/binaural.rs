//! Additive headphone ABI. File access and FFT planning are confined to
//! control-side construction and preparation of a replacement.
use super::*;
#[cfg(test)]
use crate::convolution::ConvolverBank;
use crate::convolution::{StereoMatrixConvolver, parse_wav_bytes};
use nsp_binaural::{self as b, Snapshot, profile_file::ProfileKind, room::MeasuredRoom};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

#[path = "profile_exchange.rs"]
mod profile_exchange;
use profile_exchange::{ProfileExchange, Replacement, Transition};

const DECODER: usize = 16;
const NEAR_FIELD_DVF: usize = 17;
// Private snapshot only. Scalar values can be applied to the matching bank
// even if several file and mode changes race with a single render callback.
const BANK_ID: usize = 18;
const SETTINGS_WORDS: usize = 19;
const DRR_AND_TILT: usize = SETTINGS_WORDS;
const DRR_PLAN_START: usize = DRR_AND_TILT + 1;
const ROOM_PLAN_START: usize = DRR_PLAN_START + b::DRR_COMP_PLAN_WORDS;
const LIVE_BUNDLE_WORDS: usize = ROOM_PLAN_START + b::ROOM_PLAN_WORDS;
pub(super) type BinauralSettings = [u64; SETTINGS_WORDS];

fn canonical_f32_bits(value: f32) -> u32 {
    if value == 0.0 {
        0.0_f32.to_bits()
    } else {
        value.to_bits()
    }
}

fn pack_bundle(
    words: BinauralSettings,
    drr_bits: u32,
    tilt_bits: u32,
    drr_plan: b::DrrCompPlan,
    room_plan: b::RoomPlan,
) -> [u64; LIVE_BUNDLE_WORDS] {
    let mut bundle = [0_u64; LIVE_BUNDLE_WORDS];
    bundle[..SETTINGS_WORDS].copy_from_slice(&words);
    bundle[DRR_AND_TILT] = u64::from(drr_bits) | (u64::from(tilt_bits) << 32);
    bundle[DRR_PLAN_START..ROOM_PLAN_START].copy_from_slice(&drr_plan.words());
    bundle[ROOM_PLAN_START..LIVE_BUNDLE_WORDS].copy_from_slice(&room_plan.words());
    bundle
}

fn unpack_bundle(
    bundle: [u64; LIVE_BUNDLE_WORDS],
) -> (BinauralSettings, u32, u32, b::DrrCompPlan, b::RoomPlan) {
    let words: BinauralSettings = std::array::from_fn(|i| bundle[i]);
    let packed = bundle[DRR_AND_TILT];
    let drr_bits = packed as u32;
    let tilt_bits = (packed >> 32) as u32;
    let drr_plan = b::DrrCompPlan::from_words(std::array::from_fn(|i| bundle[DRR_PLAN_START + i]));
    let room_plan = b::RoomPlan::from_words(std::array::from_fn(|i| bundle[ROOM_PLAN_START + i]));
    (words, drr_bits, tilt_bits, drr_plan, room_plan)
}

/// Versioned extension entries for the frozen NativeBinauralConfig ABI.
///
/// The base configuration remains byte-for-byte compatible through v4. New
/// control-plane options are carried in this bounded TLV envelope instead of
/// growing the public struct. Bit 31 marks an entry as required.
#[repr(C)]
pub struct NativeBinauralTlvEntry {
    pub tag: u32,
    pub len: u32,
    pub payload: *const u8,
}

pub const TAG_BASE_CONFIG_V4: u32 = 0x8000_0001;
pub const TAG_BINASPECT_ENABLED: u32 = 0x0000_0002;
pub const TAG_HPTF_COMPENSATION_POLICY: u32 = 0x8000_0003;
pub const TAG_LOW_LATENCY_MODE: u32 = 0x8000_0004;
pub const TAG_DRR_FR_COMP: u32 = 0x8000_0005;
pub const TAG_PREFERENCE_TILT: u32 = 0x8000_0006;
const TLV_REQUIRED: u32 = 0x8000_0000;
const TLV_MAX_ENTRIES: u32 = 64;
const TLV_MAX_PAYLOAD: u32 = 65_536;
const ERR_UNKNOWN_REQUIRED_TLV: i32 = -110;
const ERR_INVALID_TLV: i32 = -111;

/// Version 1 is also the common prefix of the version 2 wire layout.
#[repr(C)]
pub struct NativeBinauralConfig {
    pub size: u32,
    pub version: u32,
    pub mode: u32,
    pub match_loudness: u32,
    pub max_direct: u32,
    pub order: u32,
    pub radius_mm: f32,
    pub externalization: f32,
    pub rt60: f32,
    pub dimensions: [f32; 3],
    pub front_db: f32,
    pub lfe_db: f32,
    pub angle: f32,
    pub feed: f32,
    pub cutoff: f32,
    pub delay_us: f32,
    pub sofa: *const c_char,
    pub brir: *const c_char,
}

#[repr(C)]
struct NativeBinauralConfigV2 {
    base: NativeBinauralConfig,
    decoder: u32,
    near_field_dvf: u32,
}

const TRACKING: u32 = 1;
const REPLACE_PROFILES: u32 = 2;

#[repr(C)]
struct NativeBinauralConfigV3 {
    base: NativeBinauralConfigV2,
    flags: u32,
    prediction_us: u32,
}

/// Optional decay shortening for a directional room. The v4 DSP envelope
/// and this inner headphone header are independent versioned structures.
#[repr(C)]
struct NativeBinauralConfigV4 {
    base: NativeBinauralConfigV3,
    decay_trim_s: f32,
    reserved: u32,
}

struct CheckedConfig {
    words: BinauralSettings,
    sofa: *const c_char,
    brir: *const c_char,
    flags: u32,
    prediction_us: u32,
    decay_trim_s: Option<f32>,
}

impl NativeBinauralConfig {
    // Read only the header until both size and version identify an exact
    // layout. In particular, never form a v2 reference to a v1 allocation.
    unsafe fn read_checked(ptr: *const Self) -> Option<CheckedConfig> {
        if ptr.is_null() || !ptr.is_aligned() {
            return None;
        }
        let [size, version] = unsafe { ptr.cast::<[u32; 2]>().read() };
        let mut decay_trim_s = None;
        let (base, decoder, near_field_dvf, flags, prediction_us) = match (version, size as usize) {
            (1, n) if n == size_of::<Self>() => (unsafe { &*ptr }, 1, 1, 0, 0),
            (2, n) if n == size_of::<NativeBinauralConfigV2>() => {
                let v2 = unsafe { &*ptr.cast::<NativeBinauralConfigV2>() };
                (&v2.base, v2.decoder, v2.near_field_dvf, 0, 0)
            }
            (3 | 4, n)
                if (version == 3 && n == size_of::<NativeBinauralConfigV3>())
                    || (version == 4 && n == size_of::<NativeBinauralConfigV4>()) =>
            {
                let v3 = unsafe { &*ptr.cast::<NativeBinauralConfigV3>() };
                if version == 4 {
                    let v4 = unsafe { &*ptr.cast::<NativeBinauralConfigV4>() };
                    if v4.reserved != 0
                        || !v4.decay_trim_s.is_finite()
                        || v4.decay_trim_s < 0.
                        || v3.base.base.brir.is_null()
                    {
                        return None;
                    }
                    decay_trim_s = Some(v4.decay_trim_s);
                }
                if !(matches!(v3.flags, TRACKING | REPLACE_PROFILES)
                    || (version == 4 && v3.flags == 0))
                    || v3.prediction_us > 15_000
                    || (v3.flags != TRACKING && v3.prediction_us != 0)
                {
                    return None;
                }
                let v2 = &v3.base;
                (
                    &v2.base,
                    v2.decoder,
                    v2.near_field_dvf,
                    v3.flags,
                    v3.prediction_us,
                )
            }
            _ => return None,
        };
        Some(CheckedConfig {
            words: base.settings(decoder, near_field_dvf)?,
            sofa: base.sofa,
            brir: base.brir,
            flags,
            prediction_us,
            decay_trim_s,
        })
    }

    fn settings(&self, decoder: u32, near_field_dvf: u32) -> Option<BinauralSettings> {
        if decoder > 1
            || near_field_dvf > 1
            || self.mode > 2
            || self.match_loudness > 1
            || self.max_direct > 64
            || !(3..=4).contains(&self.order)
        {
            return None;
        }
        let mut w = [0; SETTINGS_WORDS];
        w[..4].copy_from_slice(&[
            self.mode.into(),
            self.match_loudness.into(),
            self.max_direct.into(),
            self.order.into(),
        ]);
        for (v, x) in w[4..DECODER].iter_mut().zip([
            self.radius_mm,
            self.externalization,
            self.rt60,
            self.dimensions[0],
            self.dimensions[1],
            self.dimensions[2],
            self.front_db,
            self.lfe_db,
            self.angle,
            self.feed,
            self.cutoff,
            self.delay_us,
        ]) {
            *v = x.to_bits().into();
        }
        w[DECODER] = decoder.into();
        w[NEAR_FIELD_DVF] = near_field_dvf.into();
        config(w).valid().then_some(w)
    }
}
fn config(w: BinauralSettings) -> b::BinauralConfig {
    let f = |i: usize| f32::from_bits(w[i] as u32);
    let mut cfg = b::BinauralConfig {
        mode: match w[0] {
            0 => b::BinauralMode::ReferenceCrossfeed,
            2 => b::BinauralMode::MeasuredControlRoomBrir,
            _ => b::BinauralMode::DynamicHybridSpatial,
        },
        equal_loudness_match: w[1] != 0,
        crossfeed: b::CrossfeedConfig {
            angle_deg: f(12),
            feed_db: f(13),
            lowpass_hz: f(14),
            itd_us: f(15),
        },
        ..Default::default()
    };
    let h = &mut cfg.hybrid;
    h.max_direct_objects = w[2] as usize;
    h.hoa_order = w[3] as u8;
    h.decoder = match w[DECODER] {
        0 => b::DecoderMode::MagLsPc,
        1 => b::DecoderMode::BiMagLs,
        _ => unreachable!("decoder validated before publication"),
    };
    h.near_field_dvf = w[NEAR_FIELD_DVF] != 0;
    h.reference = false;
    h.head_radius_m = f(4) / 1000.;
    h.externalization = f(5);
    h.rt60_mid_s = f(6);
    h.room_dims_m = [f(7), f(8), f(9)];
    h.drr_front_protect_db = f(10);
    h.preference_tilt_db_per_oct = 0.;
    h.lfe_gain_db = f(11);
    cfg.brir.lfe_gain_db = f(11);
    cfg
}
pub(super) struct BinauralLiveControl {
    pose: Arc<b::AtomicHeadPoseSlot>,
    settings: Snapshot<SETTINGS_WORDS>,
    bundle: Snapshot<LIVE_BUNDLE_WORDS>,
    committed_words: Mutex<BinauralSettings>,
    metrics: Snapshot<8>,
    decoder: u64,
    has_room: AtomicBool,
    tracking: Option<u64>,
    profiles: ProfileExchange,
    pub(super) binaspect_enabled: AtomicBool,
    pub(super) hptf_compensation_policy: AtomicU32,
    pub(super) low_latency_mode: AtomicU32,
    pub(super) drr_fr_comp_bits: AtomicU32,
    pub(super) preference_tilt_bits: AtomicU32,
    pub(super) binaspect: Arc<super::binaspect::Control>,
    #[cfg(test)]
    pose_trace: OnceLock<phase2_profiles::PoseTrace>,
}

#[derive(Debug)]
pub(super) struct ReloadError {
    pub(super) code: i32,
    pub(super) message: String,
}

impl ReloadError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

fn is_profile_size_error(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::InvalidData && error.to_string().contains("128 MiB")
}

fn is_profile_size_reason(reason: &str) -> bool {
    reason.contains("128 MiB") || reason.contains("size limit")
}

fn classify_engine_error(error: b::BinauralError) -> ReloadError {
    let message = format!("{error:?}");
    let code = match &error {
        b::BinauralError::SofaLoadFailed(reason) => {
            if is_profile_size_reason(reason) {
                ERR_BINAURAL_SOFA_TOO_LARGE
            } else if reason.starts_with("SOFA read: ") {
                ERR_BINAURAL_SOFA_READ_FAILED
            } else {
                ERR_BINAURAL_SOFA_PARSE_FAILED
            }
        }
        b::BinauralError::BrirLoadFailed(reason) => {
            if is_profile_size_reason(reason) {
                ERR_BINAURAL_BRIR_TOO_LARGE
            } else {
                ERR_BINAURAL_BRIR_PARSE_FAILED
            }
        }
        _ => ERR_INVALID_BINAURAL_CONFIG,
    };
    ReloadError::new(code, message)
}

pub(super) struct PreparedHeadphones {
    ticket: u64,
    words: BinauralSettings,
    bank: Option<Box<Replacement>>,
}

impl BinauralLiveControl {
    /// Reclaim retired profile engines on a non-real-time control caller.
    pub(super) fn reclaim(&self) {
        self.profiles.reclaim();
    }

    #[cfg(test)]
    pub(super) unsafe fn prepare_settings(
        &self,
        native: *const NativeBinauralConfig,
    ) -> Option<BinauralSettings> {
        let request = unsafe { self.prepare_reload(native) }.ok()?;
        request.bank.is_none().then_some(request.words)
    }

    pub(super) unsafe fn prepare_reload(
        &self,
        native: *const NativeBinauralConfig,
    ) -> Result<PreparedHeadphones, ReloadError> {
        unsafe { self.prepare_reload_with_ext(native, None, None) }
    }

    pub(super) unsafe fn prepare_reload_with_ext(
        &self,
        native: *const NativeBinauralConfig,
        drr_override: Option<u32>,
        tilt_override: Option<u32>,
    ) -> Result<PreparedHeadphones, ReloadError> {
        self.reclaim();
        let n = unsafe { NativeBinauralConfig::read_checked(native) }.ok_or_else(|| {
            ReloadError::new(
                ERR_INVALID_BINAURAL_CONFIG,
                "Invalid binaural configuration",
            )
        })?;
        if n.words[DECODER] != self.decoder || n.flags == TRACKING {
            return Err(ReloadError::new(
                ERR_INVALID_BINAURAL_CONFIG,
                "Incompatible binaural live reload configuration",
            ));
        }
        let mut words = n.words;
        let ticket = self.profiles.reserve().ok_or_else(|| {
            ReloadError::new(
                ERR_INVALID_BINAURAL_CONFIG,
                "Binaural reload ticket exhausted",
            )
        })?;
        let bank = if n.flags == REPLACE_PROFILES {
            // Reserve the sequence before file I/O so a slow completion cannot
            // roll back a newer successfully committed request.
            words[BANK_ID] = ticket;
            let (mut engine, room) = unsafe { prepare_engine(&n, &self.pose, self.tracking) }
                .inspect_err(|e| {
                    eprintln!("Binaural reload failed: {}", e.message);
                })?;
            let drr_bits =
                drr_override.unwrap_or_else(|| self.drr_fr_comp_bits.load(Ordering::Acquire));
            let tilt_bits =
                tilt_override.unwrap_or_else(|| self.preference_tilt_bits.load(Ordering::Acquire));
            let mut cfg = config(words);
            cfg.block_frames = block_size(self.tracking);
            cfg.hybrid.drr_fr_comp = f32::from_bits(drr_bits);
            cfg.hybrid.preference_tilt_db_per_oct = f32::from_bits(tilt_bits);
            if !engine.update(&cfg) {
                return Err(ReloadError::new(
                    ERR_INVALID_BINAURAL_CONFIG,
                    "Invalid DRR compensation state",
                ));
            }
            Some(Box::new(Replacement {
                engine,
                words,
                room,
            }))
        } else {
            if !n.sofa.is_null()
                || !n.brir.is_null()
                || (n.words[0] == 2 && !self.has_room.load(Ordering::Acquire))
            {
                return Err(ReloadError::new(
                    ERR_INVALID_BINAURAL_CONFIG,
                    "Scalar binaural reload cannot change profiles or enter missing room mode",
                ));
            }
            words[BANK_ID] = self.profiles.committed();
            None
        };
        Ok(PreparedHeadphones {
            ticket,
            words,
            bank,
        })
    }

    // Both the mixed reload and the scalar ABI hold output_updates from
    // this check through publication. Never partially commit a stale handle.
    pub(super) fn can_commit(&self, request: &PreparedHeadphones) -> bool {
        let id = request.words[BANK_ID];
        if request.bank.is_some() {
            id > self.profiles.latest_edit()
        } else {
            id == self.profiles.committed()
                && (request.words[0] != 2 || self.has_room.load(Ordering::Acquire))
        }
    }

    pub(super) fn publish_reload(&self, request: PreparedHeadphones) {
        self.publish_reload_with_ext(request, None, None);
    }

    pub(super) fn publish_reload_with_ext(
        &self,
        request: PreparedHeadphones,
        drr_override: Option<u32>,
        tilt_override: Option<u32>,
    ) {
        self.profiles.note_edit(request.ticket);
        if let Some(bank) = request.bank {
            self.has_room.store(bank.room.is_some(), Ordering::Release);
            self.profiles.publish(bank);
        }
        self.publish_state(Some(request.words), drr_override, tilt_override);
    }

    pub(super) fn output_edited(&self) {
        self.profiles.invalidate_preparations();
    }

    // Only control-thread writers can contend. The renderer reads one coherent
    // bundle per block so settings, TLV scalars, and precomputed filter plans
    // can never tear across generations.
    #[cfg(test)]
    pub(super) fn publish_settings(&self, words: BinauralSettings) {
        self.publish_state(Some(words), None, None);
    }

    pub(super) fn publish_state(
        &self,
        words_override: Option<BinauralSettings>,
        drr_override: Option<u32>,
        tilt_override: Option<u32>,
    ) {
        self.reclaim();
        let mut committed = self
            .committed_words
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(words) = words_override {
            *committed = words;
        }
        let words = *committed;
        let drr_bits = match drr_override {
            Some(bits) => {
                let canonical = canonical_f32_bits(f32::from_bits(bits));
                self.drr_fr_comp_bits.store(canonical, Ordering::Release);
                canonical
            }
            None => self.drr_fr_comp_bits.load(Ordering::Acquire),
        };
        let tilt_bits = match tilt_override {
            Some(bits) => {
                let canonical = canonical_f32_bits(f32::from_bits(bits));
                self.preference_tilt_bits
                    .store(canonical, Ordering::Release);
                canonical
            }
            None => self.preference_tilt_bits.load(Ordering::Acquire),
        };
        let mut cfg = config(words);
        cfg.hybrid.drr_fr_comp = f32::from_bits(drr_bits);
        cfg.hybrid.preference_tilt_db_per_oct = f32::from_bits(tilt_bits);
        let drr_plan = b::prepare_drr_comp(&cfg.hybrid);
        let room_plan = b::prepare_room(&cfg.hybrid);
        let bundle = pack_bundle(words, drr_bits, tilt_bits, drr_plan, room_plan);
        while !self.bundle.publish(bundle) {
            thread::yield_now();
        }
        while !self.settings.publish(words) {
            thread::yield_now();
        }
    }
}

// A zeroed snapshot would look like a rendered crossfeed block.
const NO_METRICS: [u64; 8] = [0, 0, 0, 0, 0, 0, 0, u64::MAX];

struct Matrix(StereoMatrixConvolver);
impl MeasuredRoom for Matrix {
    fn tail_frames(&self) -> usize {
        self.0.tail_frames() as usize
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn process(&mut self, stereo: &mut [[f32; 2]]) {
        self.0.process_stereo(stereo);
    }
}
// Reserve space for the borrowed object views once. A view is valid only
// while both the decoder's PCM and this scratch are borrowed for one render.
struct ObjectScratch(Box<[std::mem::MaybeUninit<b::ObjectSlice<'static>>]>);
impl ObjectScratch {
    fn new(capacity: usize) -> Self {
        Self(Box::new_uninit_slice(capacity))
    }
    fn gather<'a>(
        &'a mut self,
        input: &'a SceneIngest,
        slots: &[usize],
        range: std::ops::Range<usize>,
    ) -> Result<&'a [b::ObjectSlice<'a>], String> {
        let memory = self
            .0
            .get_mut(..slots.len())
            .ok_or("Too many binaural objects")?;
        // SAFETY: MaybeUninit has the same layout and alignment as ObjectSlice.
        // Shorten the lifetime of the *uninitialized* backing store, never a
        // live reference. No previous contents are read or dropped. All slots
        // are overwritten below before a typed slice can escape.
        let objects = unsafe {
            slice::from_raw_parts_mut(
                memory
                    .as_mut_ptr()
                    .cast::<std::mem::MaybeUninit<b::ObjectSlice<'a>>>(),
                memory.len(),
            )
        };
        for (dst, &slot) in objects.iter_mut().zip(slots) {
            let state = input.states[slot];
            dst.write(b::ObjectSlice {
                slot_id: slot as u32,
                generation: state.generation,
                raw_xyz_m: state.position.ok_or("Missing object position")?,
                // Live packets carry already weighted PCM, as in the OLR live constructors.
                gain: 1.,
                pcm: &SceneIngest::block(
                    input.compact.as_ref().map(|x| &x.0),
                    &input.pcm,
                    input.n,
                    slot,
                )[range.clone()],
            });
        }
        // SAFETY: objects.len() == slots.len(), and every write succeeded.
        Ok(unsafe { objects.assume_init_ref() })
    }
}

fn block_size(tracking: Option<u64>) -> usize {
    if tracking.is_some() {
        b::POSE_STEP_FRAMES
    } else {
        480
    }
}

const JIT_SUBBLOCK_FRAMES: usize = 120;
const JIT_SUBBLOCK_COUNT: usize = 4;

/// Preallocated assembler for the four 120-frame slices carried by one
/// transport packet. The render callback writes one slot immediately after
/// each slice and the packet layer consumes the assembled 480-frame result.
/// No audio-thread allocation or lock is involved.
struct JitSubblockRing {
    payload: Box<[[f32; JIT_SUBBLOCK_FRAMES * 2]; JIT_SUBBLOCK_COUNT]>,
    parent_seq: [u64; JIT_SUBBLOCK_COUNT],
    capture_timestamp_ns: [u64; JIT_SUBBLOCK_COUNT],
    hptf_gate: [[[f32; 2]; 2]; JIT_SUBBLOCK_COUNT],
}

impl JitSubblockRing {
    fn new() -> Self {
        Self {
            payload: Box::new([[0.; JIT_SUBBLOCK_FRAMES * 2]; JIT_SUBBLOCK_COUNT]),
            parent_seq: [0; JIT_SUBBLOCK_COUNT],
            capture_timestamp_ns: [0; JIT_SUBBLOCK_COUNT],
            hptf_gate: [[[1.; 2]; 2]; JIT_SUBBLOCK_COUNT],
        }
    }

    fn push(
        &mut self,
        parent_seq: u64,
        subblock: usize,
        timestamp_ns: u64,
        gate: [f32; 2],
        left: &[f32],
        right: &[f32],
    ) {
        if subblock >= JIT_SUBBLOCK_COUNT
            || left.len() != JIT_SUBBLOCK_FRAMES
            || right.len() != JIT_SUBBLOCK_FRAMES
        {
            return;
        }
        let dst = &mut self.payload[subblock];
        for i in 0..JIT_SUBBLOCK_FRAMES {
            dst[2 * i] = left[i];
            dst[2 * i + 1] = right[i];
        }
        self.parent_seq[subblock] = parent_seq;
        self.capture_timestamp_ns[subblock] = timestamp_ns;
        self.hptf_gate[subblock] = [gate, gate];
    }

    fn assemble(&self, parent_seq: u64, out: &mut [f32]) -> Option<(u64, [f32; 2])> {
        if out.len() != JIT_SUBBLOCK_FRAMES * JIT_SUBBLOCK_COUNT * 2
            || self.parent_seq.iter().any(|&seq| seq != parent_seq)
        {
            return None;
        }
        for (slot, chunk) in self
            .payload
            .iter()
            .zip(out.chunks_exact_mut(JIT_SUBBLOCK_FRAMES * 2))
        {
            chunk.copy_from_slice(slot);
        }
        let timestamp_ns = self.capture_timestamp_ns[0];
        let gate = [
            self.hptf_gate[0][0][0],
            self.hptf_gate[JIT_SUBBLOCK_COUNT - 1][1][1],
        ];
        Some((timestamp_ns, gate))
    }

    fn sync_planar(&mut self, parent_seq: u64, planar: &[f32]) {
        if planar.len() != JIT_SUBBLOCK_FRAMES * JIT_SUBBLOCK_COUNT * 2 {
            return;
        }
        for subblock in 0..JIT_SUBBLOCK_COUNT {
            let start = subblock * JIT_SUBBLOCK_FRAMES;
            let dst = &mut self.payload[subblock];
            for i in 0..JIT_SUBBLOCK_FRAMES {
                dst[2 * i] = planar[start + i];
                dst[2 * i + 1] = planar[480 + start + i];
            }
            self.parent_seq[subblock] = parent_seq;
        }
    }
}

// The linked API uses one 480-frame transport packet in both modes. Only a
// caller that explicitly opted into tracking changes the internal hop.
unsafe fn prepare_engine(
    native: &CheckedConfig,
    slot: &Arc<b::AtomicHeadPoseSlot>,
    tracking: Option<u64>,
) -> Result<(Box<b::BinauralEngine>, Option<profile_exchange::RoomKey>), ReloadError> {
    let mut cfg = config(native.words);
    cfg.block_frames = block_size(tracking);
    let path = |p: *const c_char,
                kind: ProfileKind,
                read_code: i32|
     -> Result<Option<String>, ReloadError> {
        if p.is_null() {
            return Ok(None);
        }
        // SAFETY: all paths supplied by the control caller remain valid
        // through preparation. Neither the worker nor the ticket borrows them.
        let s = unsafe { CStr::from_ptr(p) }
            .to_str()
            .map_err(|e| ReloadError::new(read_code, e.to_string()))?;
        kind.validate(s)
            .map_err(|e| ReloadError::new(read_code, e.to_string()))?;
        Ok(Some(s.into()))
    };
    cfg.hybrid.sofa_path = path(
        native.sofa,
        ProfileKind::Sofa,
        ERR_BINAURAL_SOFA_READ_FAILED,
    )?;
    cfg.brir.brir_path = path(
        native.brir,
        ProfileKind::Brir,
        ERR_BINAURAL_BRIR_READ_FAILED,
    )?;
    cfg.brir.decay_trim_s = native.decay_trim_s;
    let mut identity = None;
    let room = if let Some(file) = &cfg.brir.brir_path {
        let bytes = ProfileKind::Brir.read(file).map_err(|e| {
            let code = if is_profile_size_error(&e) {
                ERR_BINAURAL_BRIR_TOO_LARGE
            } else {
                ERR_BINAURAL_BRIR_READ_FAILED
            };
            ReloadError::new(code, e.to_string())
        })?;
        identity = Some(profile_exchange::RoomKey::new(&bytes, native.decay_trim_s));
        if file.to_ascii_lowercase().ends_with(".sofa")
            || b::brir_profile::is_multichannel_wav(&bytes)
        {
            let profile =
                b::brir_profile::PreparedBrir::from_file_bytes(file, bytes, cfg.brir.decay_trim_s)
                    .map_err(classify_engine_error)?;
            let brir =
                b::brir::BrirRoom::new(profile, cfg.block_frames).map_err(classify_engine_error)?;
            return b::BinauralEngine::with_brir(cfg, slot.clone(), brir)
                .map(|engine| (Box::new(engine), identity))
                .map_err(classify_engine_error);
        }
        if native.decay_trim_s.is_some() {
            return Err(ReloadError::new(
                ERR_BINAURAL_BRIR_DECAY_TRIM_UNSUPPORTED,
                "Decay trim requires a multichannel WAV or room SOFA",
            ));
        }
        let wav = parse_wav_bytes(&bytes).map_err(|e| {
            let code = if e.code == crate::convolution::ERR_CHANNEL_MISMATCH {
                ERR_BINAURAL_BRIR_INVALID_CHANNELS
            } else {
                ERR_BINAURAL_BRIR_PARSE_FAILED
            };
            ReloadError::new(code, e.to_string())
        })?;
        if wav.channels.len() != 4 {
            return Err(ReloadError::new(
                ERR_BINAURAL_BRIR_INVALID_CHANNELS,
                "Expected a four-channel matrix or a supported multichannel BRIR",
            ));
        }
        let ir = [
            wav.channels[0].as_slice(),
            wav.channels[1].as_slice(),
            wav.channels[2].as_slice(),
            wav.channels[3].as_slice(),
        ];
        Some(Box::new(Matrix(
            StereoMatrixConvolver::from_impulses(ir, 0.)
                .map_err(|e| ReloadError::new(ERR_BINAURAL_BRIR_PARSE_FAILED, e.to_string()))?,
        )) as Box<dyn MeasuredRoom>)
    } else {
        None
    };
    b::BinauralEngine::with_room(cfg, slot.clone(), room)
        .map(|engine| (Box::new(engine), identity))
        .map_err(classify_engine_error)
}

pub(super) struct Stage {
    pub(super) ingest: SceneIngest,
    pub(super) live: Arc<BinauralLiveControl>,
    engine: Box<b::BinauralEngine>,
    transition: Transition,
    lanes: StageLaneState,
    planar: Vec<f32>,
    objects: ObjectScratch,
    last: BinauralSettings,
    last_drr_fr_comp_bits: u32,
    last_preference_tilt_bits: u32,
    last_hptf_gate: [f32; 2],
    jit_ring: JitSubblockRing,
}
trait SubblockHandoff {
    const ENABLED: bool;
    fn publish(&mut self, subblock: usize, pcm: &[f32], gate: [f32; 2]) -> Result<(), String>;
}
struct NoSubblockHandoff;
impl SubblockHandoff for NoSubblockHandoff {
    const ENABLED: bool = false;
    #[inline(always)]
    fn publish(&mut self, _: usize, _: &[f32], _: [f32; 2]) -> Result<(), String> {
        Ok(())
    }
}
struct FnSubblockHandoff<F> {
    callback: F,
    published: bool,
}
impl<F> FnSubblockHandoff<F> {
    fn new(callback: F) -> Self {
        Self {
            callback,
            published: false,
        }
    }
}
impl<F> SubblockHandoff for FnSubblockHandoff<F>
where
    F: FnMut(usize, &[f32], [f32; 2]) -> Result<(), String>,
{
    const ENABLED: bool = true;
    #[inline(always)]
    fn publish(&mut self, subblock: usize, pcm: &[f32], gate: [f32; 2]) -> Result<(), String> {
        self.published = true;
        (self.callback)(subblock, pcm, gate)
    }
}
#[cold]
#[inline(never)]
fn format_render_error(error: impl std::fmt::Debug) -> String {
    format!("Binaural render: {error:?}")
}

impl Stage {
    unsafe fn new(native: *const NativeBinauralConfig, compact: bool) -> Result<Self, String> {
        let native = unsafe { NativeBinauralConfig::read_checked(native) }
            .ok_or("Invalid binaural configuration")?;
        if native.flags == REPLACE_PROFILES {
            return err("Profile replacement requires an active pipeline");
        }
        let last = native.words;
        let tracking = (native.flags == TRACKING).then(|| {
            // Initialize the QPC frequency on the control thread.
            let _ = qpc_ns();
            u64::from(native.prediction_us) * 1000
        });
        let pose = Arc::new(b::AtomicHeadPoseSlot::new());
        let (engine, room) =
            unsafe { prepare_engine(&native, &pose, tracking) }.map_err(|e| e.message)?;
        let initial_drr_plan = b::prepare_drr_comp(&config(last).hybrid);
        let initial_room_plan = b::prepare_room(&config(last).hybrid);
        let zero_bits = 0.0_f32.to_bits();
        let initial_bundle = pack_bundle(
            last,
            zero_bits,
            zero_bits,
            initial_drr_plan,
            initial_room_plan,
        );
        let live = Arc::new(BinauralLiveControl {
            pose,
            settings: Snapshot::new(last),
            bundle: Snapshot::new(initial_bundle),
            committed_words: Mutex::new(last),
            metrics: Snapshot::new(NO_METRICS),
            decoder: last[DECODER],
            has_room: AtomicBool::new(!native.brir.is_null()),
            tracking,
            profiles: ProfileExchange::default(),
            binaspect_enabled: AtomicBool::new(false),
            hptf_compensation_policy: AtomicU32::new(0),
            low_latency_mode: AtomicU32::new(0),
            drr_fr_comp_bits: AtomicU32::new(zero_bits),
            preference_tilt_bits: AtomicU32::new(zero_bits),
            binaspect: super::binaspect::Control::new(),
            #[cfg(test)]
            pose_trace: OnceLock::new(),
        });
        let initial_drr_fr_comp_bits = live.drr_fr_comp_bits.load(Ordering::Acquire);
        let initial_preference_tilt_bits = live.preference_tilt_bits.load(Ordering::Acquire);
        let mut ingest = SceneIngest::new(480, false, !compact);
        ingest.extended_bed = true;
        Ok(Self {
            ingest,
            objects: ObjectScratch::new(if compact {
                COMPACT_OBJECTS
            } else {
                RENDER_SLOTS
            }),
            engine,
            transition: Transition::new(block_size(tracking), room),
            live,
            lanes: Default::default(),
            planar: vec![0.; 960],
            last,
            last_drr_fr_comp_bits: initial_drr_fr_comp_bits,
            last_preference_tilt_bits: initial_preference_tilt_bits,
            last_hptf_gate: [1., 1.],
            jit_ring: JitSubblockRing::new(),
        })
    }
    pub(super) fn jit_direct_handoff_active(&self) -> bool {
        self.live.low_latency_mode.load(Ordering::Acquire) == 2 && self.live.tracking.is_some()
    }
    pub(super) fn process<'a>(
        &'a mut self,
        seq: u64,
        sources: &[(usize, usize, &[u8], u64)],
        tap: &mut telemetry::Producer,
        unified: bool,
        upmix: Option<&[f32]>,
        out: &mut [f32],
    ) -> Result<Option<&'a [f32]>, String> {
        let (low_latency_mode, frames) = self.prepare_process(out)?;
        let last = &mut self.last;
        let last_drr_fr_comp_bits = &mut self.last_drr_fr_comp_bits;
        let last_preference_tilt_bits = &mut self.last_preference_tilt_bits;
        let planar = &mut self.planar[..];
        let engine = &mut self.engine;
        let transition = &mut self.transition;
        let live = &self.live;
        let lanes = &mut self.lanes;
        let scratch = &mut self.objects;
        let jit_ring = &mut self.jit_ring;
        let policy = live.hptf_compensation_policy.load(Ordering::Acquire);
        let mut gate_start = transition.last_hptf_gate();
        let mut gate_end = gate_start;
        let mut handoff = NoSubblockHandoff;
        let render = |input: &SceneIngest, block: DecodedBlock<'_>| {
            Self::render_decoded_block(
                seq,
                low_latency_mode,
                frames,
                policy,
                last,
                last_drr_fr_comp_bits,
                last_preference_tilt_bits,
                planar,
                engine,
                transition,
                live,
                lanes,
                scratch,
                jit_ring,
                &mut gate_start,
                &mut gate_end,
                &mut handoff,
                input,
                block,
            )?;
            Ok(planar)
        };
        let pcm = self
            .ingest
            .decode_sources(seq, sources, Some(tap), unified, upmix, render)?;
        if frames == JIT_SUBBLOCK_FRAMES && low_latency_mode != 1 {
            jit_ring.sync_planar(seq, pcm);
        }
        for (i, row) in out.chunks_exact_mut(2).enumerate() {
            row.copy_from_slice(&[pcm[i], pcm[480 + i]]);
        }
        self.finalize_process(seq, low_latency_mode, frames, gate_start, gate_end, out);
        Ok(Some(&self.planar[..]))
    }
    pub(super) fn render_jit_subblocks<'a, F>(
        &'a mut self,
        seq: u64,
        sources: &[(usize, usize, &[u8], u64)],
        tap: &mut telemetry::Producer,
        unified: bool,
        upmix: Option<&[f32]>,
        out: &mut [f32],
        on_subblock: F,
    ) -> Result<Option<&'a [f32]>, String>
    where
        F: FnMut(usize, &[f32], [f32; 2]) -> Result<(), String>,
    {
        let (low_latency_mode, frames) = self.prepare_process(out)?;
        let last = &mut self.last;
        let last_drr_fr_comp_bits = &mut self.last_drr_fr_comp_bits;
        let last_preference_tilt_bits = &mut self.last_preference_tilt_bits;
        let planar = &mut self.planar[..];
        let engine = &mut self.engine;
        let transition = &mut self.transition;
        let live = &self.live;
        let lanes = &mut self.lanes;
        let scratch = &mut self.objects;
        let jit_ring = &mut self.jit_ring;
        let policy = live.hptf_compensation_policy.load(Ordering::Acquire);
        let mut gate_start = transition.last_hptf_gate();
        let mut gate_end = gate_start;
        let mut handoff = FnSubblockHandoff::new(on_subblock);
        let render = |input: &SceneIngest, block: DecodedBlock<'_>| {
            Self::render_decoded_block(
                seq,
                low_latency_mode,
                frames,
                policy,
                last,
                last_drr_fr_comp_bits,
                last_preference_tilt_bits,
                planar,
                engine,
                transition,
                live,
                lanes,
                scratch,
                jit_ring,
                &mut gate_start,
                &mut gate_end,
                &mut handoff,
                input,
                block,
            )?;
            Ok(planar)
        };
        let pcm = self
            .ingest
            .decode_sources(seq, sources, Some(tap), unified, upmix, render)?;
        if frames == JIT_SUBBLOCK_FRAMES && low_latency_mode != 1 {
            jit_ring.sync_planar(seq, pcm);
        }
        for (i, row) in out.chunks_exact_mut(2).enumerate() {
            row.copy_from_slice(&[pcm[i], pcm[480 + i]]);
        }
        self.finalize_process(seq, low_latency_mode, frames, gate_start, gate_end, out);
        if !handoff.published {
            // A live control commit can switch low_latency_mode from 2 (jit) to
            // 1 or 0 after the worker observes jit_direct_handoff_active() and
            // before prepare_process() reloads the mode. Hand off the assembled
            // 480-frame block so no audio is dropped across the transition.
            handoff.publish(0, out, self.last_hptf_gate)?;
        }
        Ok(Some(&self.planar[..]))
    }
    #[inline(always)]
    fn prepare_process(&self, out: &[f32]) -> Result<(u32, usize), String> {
        if out.len() != 960 {
            return err("Expected 480 stereo frames");
        }
        let low_latency_mode = self.live.low_latency_mode.load(Ordering::Acquire);
        if low_latency_mode == 2 && self.live.tracking.is_none() {
            return err("low_latency_jit requires active head tracking and paced output");
        }
        // Keep the render hop aligned with BinauralEngine's configured
        // block_frames (120 when tracked, 480 when untracked); low_latency_mode == 1
        // disables JIT ring / direct sub-block handoff without changing engine block size.
        let frames = block_size(self.live.tracking);
        Ok((low_latency_mode, frames))
    }
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn render_decoded_block<H: SubblockHandoff>(
        seq: u64,
        low_latency_mode: u32,
        frames: usize,
        policy: u32,
        last: &mut BinauralSettings,
        last_drr_fr_comp_bits: &mut u32,
        last_preference_tilt_bits: &mut u32,
        planar: &mut [f32],
        engine: &mut Box<b::BinauralEngine>,
        transition: &mut Transition,
        live: &Arc<BinauralLiveControl>,
        lanes: &mut StageLaneState,
        scratch: &mut ObjectScratch,
        jit_ring: &mut JitSubblockRing,
        gate_start: &mut [f32; 2],
        gate_end: &mut [f32; 2],
        handoff: &mut H,
        input: &SceneIngest,
        block: DecodedBlock<'_>,
    ) -> Result<(), String> {
        let discontinuity = lanes.should_reset(
            block.discontinuity,
            480,
            transition.tail(engine.tail_frames()),
        );
        // Decode first. A malformed packet must neither consume a pending
        // asset nor advance the requested direct-object limit.
        let old_bank = last[BANK_ID];
        transition.poll(
            live,
            engine,
            *last_drr_fr_comp_bits,
            *last_preference_tilt_bits,
            last,
            discontinuity,
        );
        Self::apply_live_bundle(
            live,
            frames,
            old_bank != last[BANK_ID],
            last,
            last_drr_fr_comp_bits,
            last_preference_tilt_bits,
            engine,
            transition,
        );
        let (left, right) = planar.split_at_mut(480);
        let deadline = live.tracking.map(|ns| qpc_ns().saturating_add(ns));
        for start in (0..480).step_by(frames) {
            let end = start + frames;
            let objects = scratch.gather(input, block.dynamic, start..end)?;
            let mut beds = [b::BedSlice {
                channel: b::BedChannel::FrontLeft,
                pcm: &[],
            }; b::MAX_BED_CHANNELS - 1];
            let mut count = 0;
            let mut lfe = None;
            for (i, channel) in b::BedChannel::ALL.into_iter().enumerate() {
                if !block.seen_bed[i] {
                    continue;
                }
                let pcm = &input.bed_samples()[i * 480 + start..i * 480 + end];
                if channel == b::BedChannel::LowFrequency {
                    lfe = Some(pcm);
                } else {
                    beds[count] = b::BedSlice { channel, pcm };
                    count += 1;
                }
            }
            let frame = b::SceneFrame {
                seq,
                frames,
                discontinuity: discontinuity && start == 0,
                objects,
                beds: &beds[..count],
                lfe,
            };
            let timing = deadline.map(|base| {
                let now = qpc_ns();
                let offset = end as u64 * 1_000_000_000 / u64::from(b::SAMPLE_RATE_HZ);
                (now, base.saturating_add(offset).saturating_sub(now))
            });
            transition
                .render(
                    &live.profiles,
                    engine,
                    &frame,
                    (&mut left[start..end], &mut right[start..end]),
                    timing,
                    policy,
                )
                .map_err(format_render_error)?;
            let gate = transition.last_hptf_gate();
            if frames == JIT_SUBBLOCK_FRAMES && low_latency_mode != 1 {
                let subblock = start / JIT_SUBBLOCK_FRAMES;
                jit_ring.push(
                    seq,
                    subblock,
                    qpc_ns(),
                    gate,
                    &left[start..end],
                    &right[start..end],
                );
                if H::ENABLED && low_latency_mode == 2 {
                    handoff.publish(subblock, &jit_ring.payload[subblock], gate)?;
                }
            }
            if start == 0 {
                *gate_start = gate;
            }
            *gate_end = gate;
            #[cfg(test)]
            phase2_profiles::observe_slice(live, start, frames, engine);
        }
        Ok(())
    }
    // Keep the bundle unpack and BinauralConfig construction out of
    // SceneIngest::decode_sources's stack frame so they pop before
    // Transition::render enters the deep HOA/room render path.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn apply_live_bundle(
        live: &BinauralLiveControl,
        frames: usize,
        bank_changed: bool,
        last: &mut BinauralSettings,
        last_drr_fr_comp_bits: &mut u32,
        last_preference_tilt_bits: &mut u32,
        engine: &mut Box<b::BinauralEngine>,
        transition: &mut Transition,
    ) {
        let Some((w, drr_bits, preference_tilt_bits, drr_plan, room_plan)) =
            live.bundle.read().map(unpack_bundle)
        else {
            return;
        };
        // Apply settings and precomputed filter plans from one coherent
        // control-thread generation only when the bundle matches the active
        // bank. Deferring a mismatched bank prevents pairing one room's
        // geometry with another generation's precomputed plans.
        if w[BANK_ID] != last[BANK_ID]
            || (w == *last
                && drr_bits == *last_drr_fr_comp_bits
                && preference_tilt_bits == *last_preference_tilt_bits
                && !bank_changed)
        {
            return;
        }
        let drr_changed = drr_bits != *last_drr_fr_comp_bits
            || preference_tilt_bits != *last_preference_tilt_bits;
        let mut cfg = config(w);
        cfg.block_frames = frames;
        cfg.hybrid.drr_fr_comp = f32::from_bits(drr_bits);
        cfg.hybrid.preference_tilt_db_per_oct = f32::from_bits(preference_tilt_bits);
        if engine.update_precomputed(&cfg, drr_plan, room_plan) {
            if w[0] != last[0] {
                transition.retarget_cold(&live.profiles, engine);
            }
            if drr_changed {
                transition.update_fading_drr(&cfg.hybrid, drr_plan);
            }
            *last = w;
            *last_drr_fr_comp_bits = drr_bits;
            *last_preference_tilt_bits = preference_tilt_bits;
        }
    }
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn finalize_process(
        &mut self,
        seq: u64,
        low_latency_mode: u32,
        frames: usize,
        gate_start: [f32; 2],
        gate_end: [f32; 2],
        out: &mut [f32],
    ) {
        let mut publish_timestamp_ns = self.engine.pose_timestamp_ns();
        if frames == JIT_SUBBLOCK_FRAMES && low_latency_mode != 1 {
            // Complete the four slices before publishing one transport packet
            // to recording and Binaspect.
            if let Some((timestamp_ns, gate)) = self.jit_ring.assemble(seq, out) {
                publish_timestamp_ns = timestamp_ns;
                self.last_hptf_gate = gate;
            }
            let (left, right) = self.planar.split_at_mut(480);
            for (i, row) in out.chunks_exact(2).enumerate() {
                left[i] = row[0];
                right[i] = row[1];
            }
        }
        self.live
            .binaspect
            .push(out, seq, self.last[0] as u32, publish_timestamp_ns);
        if frames == 480 || low_latency_mode == 1 {
            self.last_hptf_gate = [gate_start[0], gate_end[1]];
        }
        let m = self.engine.metrics();
        let (ild, ic) = self
            .transition
            .correlation()
            .unwrap_or((m.measured_ild_db, m.measured_ic));
        self.live.metrics.publish([
            m.active_direct_objects.into(),
            m.overflow_hoa_objects.into(),
            m.active_bed_channels.into(),
            (m.mode_xfade_active || self.transition.fading()).into(),
            // Keep the timestamp of the pose consumed by this block. The
            // control-side reader computes age without a render clock query.
            self.engine.pose_timestamp_ns(),
            ild.to_bits().into(),
            ic.to_bits().into(),
            self.last[0],
        ]);
    }
    pub(super) fn last_hptf_gate(&self) -> [f32; 2] {
        self.last_hptf_gate
    }
    pub(super) fn finish(&mut self) -> Result<Vec<f32>, String> {
        // A pipeline can fail to start after binding its output callback.
        // An unused renderer has no delay memory to drain or publish.
        if self.ingest.mapping.frames == 0 {
            return Ok(Vec::new());
        }
        let n = self.transition.tail(self.engine.tail_frames());
        let frames = block_size(self.live.tracking);
        let mut tail = Vec::with_capacity(n * 2);
        let frame = b::SceneFrame {
            seq: 0,
            frames,
            discontinuity: false,
            objects: &[],
            beds: &[],
            lfe: None,
        };
        for offset in (0..n).step_by(frames) {
            let (l, r) = self.planar.split_at_mut(480);
            self.transition
                .render(
                    &self.live.profiles,
                    &mut self.engine,
                    &frame,
                    (&mut l[..frames], &mut r[..frames]),
                    self.live.tracking.map(|ns| (qpc_ns(), ns)),
                    self.live.hptf_compensation_policy.load(Ordering::Acquire),
                )
                .map_err(|e| format!("{e:?}"))?;
            self.last_hptf_gate = self.transition.last_hptf_gate();
            for i in 0..(n - offset).min(frames) {
                tail.extend([l[i], r[i]]);
            }
        }
        Ok(tail)
    }
}

/// Bit 0 enables extended static beds. Bit 1 enables coordinated v4 output
/// reloads. Bit 2 identifies the P1 renderer and v2 headphone configuration.
/// Bits 3, 4 and 5 enable timed tracking, multichannel rooms and v3 profile
/// replacement respectively. Bit 6 adds the v4 measured-room decay trim.
/// Bits 7 through 12 advertise TLV, HpTF, Binaspect v1, low-latency mode,
/// Binaspect v2, and live DRR FR controls independently.
#[unsafe(no_mangle)]
pub extern "C" fn nsp_pipeline_binaural_capabilities() -> u32 {
    0x1fff
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_create_binaural_live(
    capacity: u32,
    path: *const c_char,
    record: u32,
    native: *const NativeBinauralConfig,
    unified: u32,
    profile: u32,
    upmix: *const UnifiedUpmix,
) -> *mut c_void {
    if path.is_null()
        || !upmix.is_aligned()
        || !(1..=256).contains(&capacity)
        || record > 1
        || unified > 1
        || profile > 1
        || (unified == 0 && (profile != 0 || !upmix.is_null()))
    {
        return std::ptr::null_mut();
    }
    let create = || -> Result<*mut c_void, String> {
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|e| e.to_string())?;
        let mut stage = unsafe { Stage::new(native, profile == 1) }?;
        let expansion = if profile == 1 {
            let (expansion, prepared) = Expansion::new(480);
            stage
                .ingest
                .enable_compact(prepared, expansion.object_budget_drops.clone());
            Some(expansion)
        } else {
            if unified != 0 {
                stage.ingest.enable_unified();
            }
            None
        };
        let joint = unsafe { open_joint(upmix.as_ref()) }?;
        let mut p = Box::new(Pipeline::with_ingress(
            480,
            capacity as usize,
            false,
            1.,
            path,
            Backend::Binaural(Box::new(stage)),
            record != 0,
            false,
            unified != 0,
            joint,
        )?);
        p.expansion = expansion;
        if unified != 0 {
            let address = std::ptr::from_ref(p.as_ref()) as usize;
            for input in &mut p.inputs {
                input.pipeline = address;
            }
        }
        Ok(Box::into_raw(p).cast())
    };
    catch_unwind(|| {
        create().unwrap_or_else(|e| {
            eprintln!("Binaural initialization failed: {e}");
            std::ptr::null_mut()
        })
    })
    .unwrap_or(std::ptr::null_mut())
}

unsafe fn control<'a>(p: *mut c_void) -> Option<&'a BinauralLiveControl> {
    if !p.cast::<Pipeline>().is_aligned() {
        return None;
    }
    unsafe { p.cast::<Pipeline>().as_ref() }?
        .live_binaural
        .as_deref()
}

/// Pose timestamps use Windows QPC nanoseconds. Zero means unknown age.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_set_head_pose(
    p: *mut c_void,
    pose: *const b::HeadPose,
) -> i32 {
    catch_unwind(|| {
        let Some(live) = (unsafe { control(p) }) else {
            return -1;
        };
        if pose.is_null() || !pose.is_aligned() {
            return -1;
        }
        let pose = unsafe { *pose };
        // A wall-clock timestamp in a monotonic slot would make every later
        // QPC sample look stale. Validate against the same clock as age_us.
        if (pose.timestamp_ns != 0 && pose.timestamp_ns > qpc_ns()) || !live.pose.publish(pose) {
            return -1;
        }
        live.binaspect.set_pose(pose);
        0
    })
    .unwrap_or(-1000)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_binaspect_read_v1(
    p: *mut c_void,
    out: *mut super::binaspect::NativeBinaspectSnapshotV1,
) -> i32 {
    catch_unwind(|| {
        let Some(live) = (unsafe { control(p) }) else {
            return -1;
        };
        if out.is_null() || !out.is_aligned() {
            return -1;
        }
        if !live.binaspect_enabled.load(Ordering::Acquire) {
            return 1;
        }
        unsafe { out.write(live.binaspect.snapshot()) };
        0
    })
    .unwrap_or(-1000)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_update_binaural_config(
    p: *mut c_void,
    native: *const NativeBinauralConfig,
) -> i32 {
    catch_unwind(|| {
        let Some(live) = (unsafe { control(p) }) else {
            return -1;
        };
        let Ok(request) = (unsafe { live.prepare_reload(native) }) else {
            return -1;
        };
        // control() already checked this handle. Use the same control-only
        // serialization as the coordinated v4 output reload.
        let pipeline = unsafe { &*p.cast::<Pipeline>() };
        let _update = pipeline
            .output_updates
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !live.can_commit(&request) {
            return -1;
        }
        live.publish_reload(request);
        0
    })
    .unwrap_or(-1000)
}

struct PreparedBinauralExt {
    output_updates: Arc<Mutex<()>>,
    live: Arc<BinauralLiveControl>,
    request: Option<PreparedHeadphones>,
    binaspect_enabled: Option<bool>,
    hptf_compensation_policy: Option<u32>,
    low_latency_mode: Option<u32>,
    drr_fr_comp_bits: Option<u32>,
    preference_tilt_bits: Option<u32>,
}

unsafe fn prepare_binaural_ext(
    p: *mut c_void,
    entries: *const NativeBinauralTlvEntry,
    entry_count: u32,
    out_prepared: *mut *mut c_void,
) -> i32 {
    if p.is_null()
        || !p.cast::<Pipeline>().is_aligned()
        || (entry_count != 0 && (entries.is_null() || !entries.is_aligned()))
        || entry_count > TLV_MAX_ENTRIES
    {
        return ERR_INVALID_TLV;
    }
    let pipeline = unsafe { &*p.cast::<Pipeline>() };
    let Some(live) = pipeline.live_binaural.as_ref().cloned() else {
        return -1;
    };
    let mut base: Option<*const NativeBinauralConfig> = None;
    let mut binaspect_enabled = None;
    let mut hptf_compensation_policy = None;
    let mut low_latency_mode = None;
    let mut drr_fr_comp_bits = None;
    let mut preference_tilt_bits = None;
    let mut seen = [0u32; TLV_MAX_ENTRIES as usize];
    let items = if entry_count == 0 {
        &[][..]
    } else {
        // SAFETY: null, alignment and bounded count were checked above. The
        // caller retains ownership for the duration of this control call.
        unsafe { slice::from_raw_parts(entries, entry_count as usize) }
    };
    for (seen_len, item) in items.iter().enumerate() {
        if item.len > TLV_MAX_PAYLOAD || (item.len > 0 && item.payload.is_null()) {
            return ERR_INVALID_TLV;
        }
        if seen[..seen_len].contains(&item.tag) {
            return ERR_INVALID_TLV;
        }
        seen[seen_len] = item.tag;
        match item.tag {
            TAG_BASE_CONFIG_V4 => {
                if item.len < 8 || !item.payload.cast::<NativeBinauralConfig>().is_aligned() {
                    return ERR_INVALID_TLV;
                }
                let header = unsafe { item.payload.cast::<[u32; 2]>().read_unaligned() };
                if header[0] != item.len {
                    return ERR_INVALID_TLV;
                }
                base = Some(item.payload.cast());
            }
            TAG_BINASPECT_ENABLED => {
                if item.len != 4 {
                    return ERR_INVALID_TLV;
                }
                let value = unsafe { item.payload.cast::<u32>().read_unaligned() };
                if value > 1 {
                    return ERR_INVALID_TLV;
                }
                binaspect_enabled = Some(value != 0);
            }
            TAG_HPTF_COMPENSATION_POLICY => {
                if item.len != 4 {
                    return ERR_INVALID_TLV;
                }
                let value = unsafe { item.payload.cast::<u32>().read_unaligned() };
                if value > 2 {
                    return ERR_INVALID_TLV;
                }
                hptf_compensation_policy = Some(value);
            }
            TAG_LOW_LATENCY_MODE => {
                if item.len != 4 {
                    return ERR_INVALID_TLV;
                }
                let value = unsafe { item.payload.cast::<u32>().read_unaligned() };
                if value > 2 || (value == 2 && live.tracking.is_none()) {
                    return ERR_INVALID_TLV;
                }
                low_latency_mode = Some(value);
            }
            TAG_DRR_FR_COMP => {
                if item.len != 4 {
                    return ERR_INVALID_TLV;
                }
                let payload = unsafe { slice::from_raw_parts(item.payload, 4) };
                let bits = u32::from_le_bytes(payload.try_into().unwrap());
                let value = f32::from_bits(bits);
                if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                    return ERR_INVALID_TLV;
                }
                drr_fr_comp_bits = Some(canonical_f32_bits(value));
            }
            TAG_PREFERENCE_TILT => {
                if item.len != 4 {
                    return ERR_INVALID_TLV;
                }
                let payload = unsafe { slice::from_raw_parts(item.payload, 4) };
                let bits = u32::from_le_bytes(payload.try_into().unwrap());
                let value = f32::from_bits(bits);
                if !value.is_finite() || !(-1.2..=0.6).contains(&value) {
                    return ERR_INVALID_TLV;
                }
                preference_tilt_bits = Some(canonical_f32_bits(value));
            }
            _ if item.tag & TLV_REQUIRED != 0 => return ERR_UNKNOWN_REQUIRED_TLV,
            _ => {}
        }
    }
    let request = match base {
        Some(base) => match unsafe {
            live.prepare_reload_with_ext(base, drr_fr_comp_bits, preference_tilt_bits)
        } {
            Ok(request) => Some(request),
            Err(e) => return e.code,
        },
        None => None,
    };
    let prepared = Box::new(PreparedBinauralExt {
        output_updates: Arc::clone(&pipeline.output_updates),
        live,
        request,
        binaspect_enabled,
        hptf_compensation_policy,
        low_latency_mode,
        drr_fr_comp_bits,
        preference_tilt_bits,
    });
    unsafe { *out_prepared = Box::into_raw(prepared).cast() };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_prepare_binaural_ext_v1(
    p: *mut c_void,
    entries: *const NativeBinauralTlvEntry,
    entry_count: u32,
    out_prepared: *mut *mut c_void,
) -> i32 {
    if out_prepared.is_null() || !out_prepared.is_aligned() {
        return ERR_INVALID_TLV;
    }
    unsafe { *out_prepared = std::ptr::null_mut() };
    catch_unwind(AssertUnwindSafe(|| unsafe {
        prepare_binaural_ext(p, entries, entry_count, out_prepared)
    }))
    .unwrap_or(ERR_INVALID_TLV)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_commit_binaural_ext_v1(prepared: *mut c_void) -> i32 {
    if prepared.is_null() || !prepared.cast::<PreparedBinauralExt>().is_aligned() {
        return ERR_INVALID_TLV;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let prepared = unsafe { Box::from_raw(prepared.cast::<PreparedBinauralExt>()) };
        let _update = prepared
            .output_updates
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(request) = &prepared.request
            && !prepared.live.can_commit(request)
        {
            return ERR_INVALID_BINAURAL_CONFIG;
        }
        if let Some(request) = prepared.request {
            prepared.live.publish_reload_with_ext(
                request,
                prepared.drr_fr_comp_bits,
                prepared.preference_tilt_bits,
            );
        } else if prepared.drr_fr_comp_bits.is_some() || prepared.preference_tilt_bits.is_some() {
            prepared.live.publish_state(
                None,
                prepared.drr_fr_comp_bits,
                prepared.preference_tilt_bits,
            );
        }
        if let Some(enabled) = prepared.binaspect_enabled {
            prepared
                .live
                .binaspect_enabled
                .store(enabled, Ordering::Release);
            prepared.live.binaspect.set_enabled(enabled);
        }
        if let Some(policy) = prepared.hptf_compensation_policy {
            prepared
                .live
                .hptf_compensation_policy
                .store(policy, Ordering::Release);
        }
        if let Some(mode) = prepared.low_latency_mode {
            prepared
                .live
                .low_latency_mode
                .store(mode, Ordering::Release);
        }
        0
    }))
    .unwrap_or(ERR_INVALID_TLV)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_discard_binaural_ext_v1(prepared: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !prepared.is_null() && prepared.cast::<PreparedBinauralExt>().is_aligned() {
            unsafe {
                drop(Box::from_raw(prepared.cast::<PreparedBinauralExt>()));
            }
        }
    }));
}

/// Immutable control-thread HpTF calibration snapshot. The bank is prepared
/// once and can be cloned into multiple pipeline reloads without touching the
/// audio callback.
struct HptfSnapshot {
    bank: Option<Box<crate::convolution::ConvolverBank>>,
}

struct PreparedHptf {
    output_updates: Arc<Mutex<()>>,
    pool_sink: Arc<Mutex<Option<crate::output_pool::Sink>>>,
    live_hptf: Arc<Mutex<Option<Arc<crate::convolution::ConvolutionLiveControl>>>>,
    bank: Option<Box<crate::convolution::ConvolverBank>>,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_hptf_snapshot_create(
    left_ir: *const f32,
    right_ir: *const f32,
    taps: u32,
    sample_rate_hz: u32,
    flags: u32,
    out_snapshot: *mut *mut c_void,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if out_snapshot.is_null() || !out_snapshot.is_aligned() {
            return crate::convolution::ERR_INVALID_ARG;
        }
        unsafe { *out_snapshot = std::ptr::null_mut() };
        if sample_rate_hz != 48_000 || flags != 0 || taps == 1 || taps > 65_536 {
            return crate::convolution::ERR_INVALID_ARG;
        }
        let bank = if taps == 0 {
            None
        } else {
            if left_ir.is_null()
                || right_ir.is_null()
                || !left_ir.is_aligned()
                || !right_ir.is_aligned()
            {
                return crate::convolution::ERR_INVALID_ARG;
            }
            let left = unsafe { slice::from_raw_parts(left_ir, taps as usize) };
            let right = unsafe { slice::from_raw_parts(right_ir, taps as usize) };
            if left.iter().chain(right).any(|sample| !sample.is_finite()) {
                return crate::convolution::ERR_INVALID_ARG;
            }
            let impulses = [Some(left), Some(right)];
            match crate::convolution::ConvolverBank::from_impulses(&impulses, true, 0.0) {
                Ok(bank) => Some(Box::new(bank)),
                Err(error) => return error.code,
            }
        };
        unsafe { *out_snapshot = Box::into_raw(Box::new(HptfSnapshot { bank })).cast() };
        0
    }))
    .unwrap_or(crate::convolution::ERR_INVALID_ARG)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_hptf_snapshot_prepare(
    p: *mut c_void,
    snapshot: *const c_void,
    out_prepared: *mut *mut c_void,
) -> i32 {
    if out_prepared.is_null() || !out_prepared.is_aligned() {
        return crate::convolution::ERR_INVALID_ARG;
    }
    unsafe { *out_prepared = std::ptr::null_mut() };
    catch_unwind(AssertUnwindSafe(|| {
        if p.is_null()
            || !p.cast::<Pipeline>().is_aligned()
            || snapshot.is_null()
            || !snapshot.cast::<HptfSnapshot>().is_aligned()
        {
            return crate::convolution::ERR_INVALID_ARG;
        }
        let pipeline = unsafe { &*p.cast::<Pipeline>() };
        if pipeline.live_binaural.is_none() {
            return crate::convolution::ERR_CHANNEL_MISMATCH;
        }
        let source = unsafe { &*snapshot.cast::<HptfSnapshot>() };
        let bank = source
            .bank
            .as_ref()
            .map(|bank| Box::new(bank.clone_fresh()));
        let existing = pipeline
            .live_hptf
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let native_pool = pipeline
            .pool_sink
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .and_then(|sink| sink.native.as_ref())
            .is_some();
        if !native_pool {
            let Some(live) = existing else {
                return crate::convolution::ERR_CHANNEL_MISMATCH;
            };
            if live.validate_update(bank.as_deref()).is_err() {
                return crate::convolution::ERR_CHANNEL_MISMATCH;
            }
        }
        unsafe {
            *out_prepared = Box::into_raw(Box::new(PreparedHptf {
                output_updates: Arc::clone(&pipeline.output_updates),
                pool_sink: Arc::clone(&pipeline.pool_sink),
                live_hptf: Arc::clone(&pipeline.live_hptf),
                bank,
            }))
            .cast();
        }
        0
    }))
    .unwrap_or(crate::convolution::ERR_INVALID_ARG)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_hptf_snapshot_commit(prepared: *mut c_void) -> i32 {
    if prepared.is_null() || !prepared.cast::<PreparedHptf>().is_aligned() {
        return crate::convolution::ERR_INVALID_ARG;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let prepared = unsafe { Box::from_raw(prepared.cast::<PreparedHptf>()) };
        let _update = prepared
            .output_updates
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut bank = prepared.bank;
        let mut pool = prepared
            .pool_sink
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(sink) = pool.as_mut()
            && let Some(processor) = sink.native.as_mut()
        {
            processor.set_prepared_hptf(bank.take());
            drop(pool);
            return 0;
        }
        drop(pool);
        let live = prepared
            .live_hptf
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(live) = live {
            if live.validate_update(bank.as_deref()).is_err() {
                return crate::convolution::ERR_CHANNEL_MISMATCH;
            }
            live.publish_prepared(bank);
            0
        } else {
            crate::convolution::ERR_CHANNEL_MISMATCH
        }
    }))
    .unwrap_or(crate::convolution::ERR_INVALID_ARG)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_hptf_snapshot_discard(prepared: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !prepared.is_null() && prepared.cast::<PreparedHptf>().is_aligned() {
            unsafe { drop(Box::from_raw(prepared.cast::<PreparedHptf>())) };
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_hptf_snapshot_destroy(snapshot: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !snapshot.is_null() && snapshot.cast::<HptfSnapshot>().is_aligned() {
            unsafe { drop(Box::from_raw(snapshot.cast::<HptfSnapshot>())) };
        }
    }));
}

#[repr(C)]
#[cfg_attr(test, derive(Debug, PartialEq, Clone, Copy))]
pub struct NativeBinauralMetrics {
    pub direct: u32,
    pub overflow: u32,
    pub beds: u32,
    pub fading: u32,
    pub age_us: u64,
    pub ild_db: f32,
    pub ic: f32,
    pub mode: u32,
}

// Zero is reserved for an inactive or untimed pose, including after a reset.
// Only a timed sample requires a clock read.
pub(super) fn pose_age_us(timestamp_ns: u64, now: impl FnOnce() -> u64) -> u64 {
    if timestamp_ns == 0 {
        0
    } else {
        (now().saturating_sub(timestamp_ns) / 1000).max(1)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_binaural_metrics(
    p: *mut c_void,
    out: *mut NativeBinauralMetrics,
) -> i32 {
    catch_unwind(|| {
        if out.is_null() || !out.is_aligned() {
            return -1;
        }
        let Some(live) = (unsafe { control(p) }) else {
            return -1;
        };
        live.reclaim();
        let Some(w) = live.metrics.read() else {
            return -1;
        };
        if w == NO_METRICS {
            return -1;
        }
        let metrics = NativeBinauralMetrics {
            direct: w[0] as u32,
            overflow: w[1] as u32,
            beds: w[2] as u32,
            fading: w[3] as u32,
            age_us: pose_age_us(w[4], qpc_ns),
            ild_db: f32::from_bits(w[5] as u32),
            ic: f32::from_bits(w[6] as u32),
            mode: w[7] as u32,
        };
        // The host may supply uninitialized storage for an output-only argument.
        unsafe { out.write(metrics) };
        0
    })
    .unwrap_or(-1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    pub(super) fn native() -> NativeBinauralConfig {
        NativeBinauralConfig {
            size: size_of::<NativeBinauralConfig>() as u32,
            version: 1,
            mode: 1,
            match_loudness: 0,
            max_direct: 1,
            order: 3,
            radius_mm: 87.5,
            externalization: 0.,
            rt60: 0.28,
            dimensions: [4.2, 5., 2.8],
            front_db: 3.,
            lfe_db: 0.,
            angle: 30.,
            feed: -4.5,
            cutoff: 700.,
            delay_us: 220.,
            sofa: null(),
            brir: null(),
        }
    }

    pub(super) fn native_v2(decoder: u32, near_field_dvf: u32) -> NativeBinauralConfigV2 {
        NativeBinauralConfigV2 {
            base: NativeBinauralConfig {
                size: size_of::<NativeBinauralConfigV2>() as u32,
                version: 2,
                ..native()
            },
            decoder,
            near_field_dvf,
        }
    }

    impl NativeBinauralConfigV2 {
        fn ptr(&self) -> *const NativeBinauralConfig {
            std::ptr::from_ref(self).cast()
        }
    }

    // Two objects and one front-left bed. Live PCM is already weighted, so the
    // zero metadata gain must not silence these three non-overlapping impulses.
    fn packet() -> Vec<u8> {
        impulses(&[(1, -0.25), (1, 0.5), (2, 0.)])
    }

    fn impulses(sources: &[(u32, f32)]) -> Vec<u8> {
        let mut data = Vec::new();
        for (id, &(typ, x)) in sources.iter().enumerate() {
            for word in [id as u32 + 1, 480, typ, 5] {
                data.extend(word.to_le_bytes());
            }
            for word in [x, -0.125, -0.5, 0.] {
                data.extend(word.to_le_bytes());
            }
        }
        for at in [80, 220, 360].into_iter().take(sources.len()) {
            for frame in 0..480 {
                data.extend(if frame == at { 0.25f32 } else { 0. }.to_le_bytes());
            }
        }
        data
    }

    pub(super) struct Handle(pub(super) *mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { nsp_pipeline_destroy(self.0) }
        }
    }
    impl Handle {
        pub(super) fn new(cfg: &NativeBinauralConfig, unified: u32, profile: u32) -> Self {
            let p = unsafe {
                nsp_pipeline_create_binaural_live(4, c"".as_ptr(), 0, cfg, unified, profile, null())
            };
            assert!(!p.is_null());
            Self(p)
        }

        pub(super) fn finish(&self) -> String {
            let len = unsafe { nsp_pipeline_finish(self.0, null_mut(), 0) };
            assert!(len > 1);
            let mut out = vec![0; len];
            assert_eq!(
                unsafe { nsp_pipeline_finish(self.0, out.as_mut_ptr(), len) },
                len
            );
            CStr::from_bytes_with_nul(&out)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned()
        }
    }

    #[test]
    fn merged_native_bed_pcm_and_dynamic_lanes_render_with_bounded_scratch() {
        fn impulses(types: &[u32]) -> Vec<u8> {
            let mut data = Vec::new();
            for (slot, &typ) in types.iter().enumerate() {
                for field in [slot as u32 + 1, 480, typ, 4] {
                    data.extend(field.to_le_bytes());
                }
                for field in [0.25f32, -0.25, -0.5, 1.] {
                    data.extend(field.to_le_bytes());
                }
            }
            data.resize(types.len() * (32 + 480 * 4), 0);
            for slot in 0..types.len() {
                let offset = types.len() * 32 + (slot * 480 + slot + 32) * 4;
                data[offset..offset + 4].copy_from_slice(&0.01f32.to_le_bytes());
            }
            data
        }
        let mut native_types = (1..=19).map(|bit| 1u32 << bit).collect::<Vec<_>>();
        native_types.push(1 << 31); // Ignore a future Windows channel type.
        let bed = impulses(&native_types);
        let pcm = impulses(&[
            0x4d50_0001,
            0x4d50_0002,
            0x4d50_0003,
            0x4d50_0004,
            0x4d50_0005,
        ]);
        let dynamic = impulses(&[1; 160]);
        for compact in [false, true] {
            let mut stage = unsafe { Stage::new(&native(), compact) }.unwrap();
            let drops = Arc::new(AtomicU64::new(0));
            if compact {
                let (_, prepared) = mpsc::channel();
                stage.ingest.enable_compact(prepared, drops.clone());
            } else {
                stage.ingest.enable_unified();
            }
            let mut tap = telemetry::Control::objects(false).producer();
            let mut out = [0.; 960];
            let expected = if compact { 64 } else { 160 };
            let scratch = stage.objects.0.as_ptr();
            for seq in 0..2 {
                stage
                    .process(
                        seq,
                        &[
                            (0, 160, &dynamic, 1),
                            (1, native_types.len(), &bed, 1),
                            (crate::unified_input::PCM, 5, &pcm, 1),
                        ],
                        &mut tap,
                        true,
                        None,
                        &mut out,
                    )
                    .unwrap();
                assert_eq!(stage.objects.0.as_ptr(), scratch);
                assert_eq!(stage.ingest.mapping.max_dynamic, expected);
                assert_eq!(stage.ingest.mapping.max_static, 22);
                let metrics = stage.engine.metrics();
                assert_eq!(metrics.active_bed_channels, 21); // LFE bypasses spatialization.
                assert_eq!(
                    metrics.active_direct_objects + metrics.overflow_hoa_objects,
                    expected as u32
                );
                assert!(out.iter().all(|x| x.is_finite()));
                assert!(out.iter().any(|x| x.abs() > 1e-6));
            }
            assert_eq!(drops.load(Ordering::Relaxed), 2 * (160 - expected) as u64);
        }
    }

    #[test]
    fn unstarted_renderer_has_no_finish_callback_payload() {
        let mut stage = unsafe { Stage::new(&native(), false) }.unwrap();
        assert!(stage.finish().unwrap().is_empty());
        assert_eq!(stage.live.metrics.read(), Some(NO_METRICS));
    }

    #[test]
    fn capabilities_and_native_layout_match_the_windows_abi() {
        let bits = nsp_pipeline_binaural_capabilities();
        assert_eq!(bits, 0x1fff);
        assert_ne!(bits & (1 << 12), 0);
        assert_eq!(bits & 1, 1, "extended static bed and PCM input");
        assert_eq!(bits & 2, 2, "coordinated v4 output reload");
        assert_eq!(bits & 4, 4, "P1 renderer and v2 headphone configuration");
        assert_eq!(size_of::<NativeBinauralConfig>(), 88);
        assert_eq!(std::mem::offset_of!(NativeBinauralConfig, sofa), 72);
        assert_eq!(std::mem::offset_of!(NativeBinauralConfig, brir), 80);
        assert_eq!(size_of::<NativeBinauralConfigV2>(), 96);
        assert_eq!(std::mem::offset_of!(NativeBinauralConfigV2, base), 0);
        assert_eq!(std::mem::offset_of!(NativeBinauralConfigV2, decoder), 88);
        assert_eq!(
            std::mem::offset_of!(NativeBinauralConfigV2, near_field_dvf),
            92
        );
        assert_eq!(size_of::<b::HeadPose>(), 48);
        assert_eq!(std::mem::offset_of!(b::HeadPose, timestamp_ns), 32);
        assert_eq!(size_of::<NativeBinauralMetrics>(), 40);
        assert_eq!(std::mem::offset_of!(NativeBinauralMetrics, mode), 32);
    }

    #[test]
    fn drr_fr_comp_tlv_validates_little_endian_values_and_updates_live_audio() {
        let pipe = Handle::new(&native(), 0, 0);
        let live = unsafe { control(pipe.0) }.unwrap();
        for value in [0.0_f32, 0.35, 1.0] {
            let payload = value.to_bits().to_le_bytes();
            let entry = NativeBinauralTlvEntry {
                tag: TAG_DRR_FR_COMP,
                len: 4,
                payload: payload.as_ptr(),
            };
            let mut prepared = null_mut();
            assert_eq!(
                unsafe {
                    nsp_pipeline_prepare_binaural_ext_v1(
                        pipe.0,
                        std::ptr::from_ref(&entry),
                        1,
                        &mut prepared,
                    )
                },
                0
            );
            assert_eq!(unsafe { nsp_pipeline_commit_binaural_ext_v1(prepared) }, 0);
            assert_eq!(
                live.drr_fr_comp_bits.load(Ordering::Acquire),
                value.to_bits()
            );
        }
        for value in [-1.2_f32, -0.8, 0.0, 0.6] {
            let payload = value.to_bits().to_le_bytes();
            let entry = NativeBinauralTlvEntry {
                tag: TAG_PREFERENCE_TILT,
                len: 4,
                payload: payload.as_ptr(),
            };
            let mut prepared = null_mut();
            assert_eq!(
                unsafe {
                    nsp_pipeline_prepare_binaural_ext_v1(
                        pipe.0,
                        std::ptr::from_ref(&entry),
                        1,
                        &mut prepared,
                    )
                },
                0
            );
            assert_eq!(unsafe { nsp_pipeline_commit_binaural_ext_v1(prepared) }, 0);
            assert_eq!(
                live.preference_tilt_bits.load(Ordering::Acquire),
                value.to_bits()
            );
        }
        for value in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
            let payload = value.to_bits().to_le_bytes();
            let entry = NativeBinauralTlvEntry {
                tag: TAG_DRR_FR_COMP,
                len: 4,
                payload: payload.as_ptr(),
            };
            let mut prepared = null_mut();
            assert_eq!(
                unsafe {
                    nsp_pipeline_prepare_binaural_ext_v1(
                        pipe.0,
                        std::ptr::from_ref(&entry),
                        1,
                        &mut prepared,
                    )
                },
                ERR_INVALID_TLV
            );
            assert!(prepared.is_null());
        }
        for value in [f32::NAN, f32::INFINITY, -1.21, 0.61] {
            let payload = value.to_bits().to_le_bytes();
            let entry = NativeBinauralTlvEntry {
                tag: TAG_PREFERENCE_TILT,
                len: 4,
                payload: payload.as_ptr(),
            };
            let mut prepared = null_mut();
            assert_eq!(
                unsafe {
                    nsp_pipeline_prepare_binaural_ext_v1(
                        pipe.0,
                        std::ptr::from_ref(&entry),
                        1,
                        &mut prepared,
                    )
                },
                ERR_INVALID_TLV
            );
            assert!(prepared.is_null());
        }
        let payload = 0.5_f32.to_bits().to_le_bytes();
        for len in [0, 3, 5] {
            let entry = NativeBinauralTlvEntry {
                tag: TAG_DRR_FR_COMP,
                len,
                payload: payload.as_ptr(),
            };
            let mut prepared = null_mut();
            assert_eq!(
                unsafe {
                    nsp_pipeline_prepare_binaural_ext_v1(
                        pipe.0,
                        std::ptr::from_ref(&entry),
                        1,
                        &mut prepared,
                    )
                },
                ERR_INVALID_TLV
            );
            assert!(prepared.is_null());
        }

        // Signed -0.0 must canonicalize to +0.0 without spurious bit churn.
        for (tag, neg_zero) in [
            (TAG_DRR_FR_COMP, (-0.0_f32).to_bits().to_le_bytes()),
            (TAG_PREFERENCE_TILT, (-0.0_f32).to_bits().to_le_bytes()),
        ] {
            let entry = NativeBinauralTlvEntry {
                tag,
                len: 4,
                payload: neg_zero.as_ptr(),
            };
            let mut prepared = null_mut();
            assert_eq!(
                unsafe {
                    nsp_pipeline_prepare_binaural_ext_v1(
                        pipe.0,
                        std::ptr::from_ref(&entry),
                        1,
                        &mut prepared,
                    )
                },
                0
            );
            assert_eq!(unsafe { nsp_pipeline_commit_binaural_ext_v1(prepared) }, 0);
        }
        assert_eq!(
            live.drr_fr_comp_bits.load(Ordering::Acquire),
            0.0_f32.to_bits()
        );
        assert_eq!(
            live.preference_tilt_bits.load(Ordering::Acquire),
            0.0_f32.to_bits()
        );

        // TLV-only publish must coherently update both scalar bits AND the
        // precomputed DrrCompPlan so the rendered audio actually changes.
        let mut baseline_stage = unsafe { Stage::new(&native(), false) }.unwrap();
        let mut stage = unsafe { Stage::new(&native(), false) }.unwrap();
        let mut tap_base = telemetry::Control::objects(false).producer();
        let mut tap = telemetry::Control::objects(false).producer();
        let mut out_base = vec![0.; 960];
        let mut out = vec![0.; 960];
        baseline_stage
            .process(
                0,
                &[(0, 1, &impulses(&[(1, 0.25)]), 0)],
                &mut tap_base,
                false,
                None,
                &mut out_base,
            )
            .unwrap();
        stage
            .live
            .publish_state(None, Some(0.5_f32.to_bits()), Some((-0.8_f32).to_bits()));
        let expected_plan = {
            let mut cfg = config(stage.last);
            cfg.hybrid.drr_fr_comp = 0.5;
            cfg.hybrid.preference_tilt_db_per_oct = -0.8;
            b::prepare_drr_comp(&cfg.hybrid)
        };
        stage
            .process(
                0,
                &[(0, 1, &impulses(&[(1, 0.25)]), 0)],
                &mut tap,
                false,
                None,
                &mut out,
            )
            .unwrap();
        assert!(out.iter().all(|sample| sample.is_finite()));
        assert_eq!(stage.last_drr_fr_comp_bits, 0.5_f32.to_bits());
        assert_eq!(stage.last_preference_tilt_bits, (-0.8_f32).to_bits());
        assert_eq!(stage.engine.drr_plan(), expected_plan);
        let diff: f32 = out
            .iter()
            .zip(&out_base)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(
            diff > 1e-3,
            "expected audible DRR/tilt change from TLV publish, max diff={diff}"
        );

        // Combined TAG_BASE_CONFIG_V4 + TAG_DRR_FR_COMP commit must publish
        // the incoming DRR plan in the same coherent bundle (never stale).
        let base_cfg = native();
        let drr_payload = 0.85_f32.to_bits().to_le_bytes();
        let entries = [
            NativeBinauralTlvEntry {
                tag: TAG_BASE_CONFIG_V4,
                len: size_of::<NativeBinauralConfig>() as u32,
                payload: std::ptr::from_ref(&base_cfg).cast(),
            },
            NativeBinauralTlvEntry {
                tag: TAG_DRR_FR_COMP,
                len: 4,
                payload: drr_payload.as_ptr(),
            },
        ];
        let mut prepared = null_mut();
        assert_eq!(
            unsafe {
                nsp_pipeline_prepare_binaural_ext_v1(
                    pipe.0,
                    entries.as_ptr(),
                    entries.len() as u32,
                    &mut prepared,
                )
            },
            0
        );
        assert_eq!(unsafe { nsp_pipeline_commit_binaural_ext_v1(prepared) }, 0);
        let (words, drr_bits, tilt_bits, committed_plan, _) =
            unpack_bundle(live.bundle.read().unwrap());
        assert_eq!(drr_bits, 0.85_f32.to_bits());
        assert_eq!(tilt_bits, 0.0_f32.to_bits());
        let mut expected_cfg = config(words);
        expected_cfg.hybrid.drr_fr_comp = 0.85;
        expected_cfg.hybrid.preference_tilt_db_per_oct = 0.0;
        assert_eq!(committed_plan, b::prepare_drr_comp(&expected_cfg.hybrid));
    }

    #[test]
    fn hptf_one_tap_is_rejected() {
        let mut snapshot = std::ptr::null_mut();
        let code = unsafe {
            nsp_hptf_snapshot_create(
                std::ptr::null(),
                std::ptr::null(),
                1,
                48_000,
                0,
                &mut snapshot,
            )
        };
        assert_eq!(code, crate::convolution::ERR_INVALID_ARG);
        assert!(snapshot.is_null());
    }

    #[test]
    fn jit_subblocks_assemble_payload_timestamp_and_gate_continuity() {
        let mut ring = JitSubblockRing::new();
        for subblock in 0..JIT_SUBBLOCK_COUNT {
            let left = vec![subblock as f32; JIT_SUBBLOCK_FRAMES];
            let right = vec![(subblock + 1) as f32; JIT_SUBBLOCK_FRAMES];
            ring.push(
                41,
                subblock,
                1_000 + subblock as u64,
                [0.5, 0.75],
                &left,
                &right,
            );
        }
        let mut out = vec![0.; JIT_SUBBLOCK_FRAMES * JIT_SUBBLOCK_COUNT * 2];
        let (timestamp, gate) = ring.assemble(41, &mut out).expect("complete JIT packet");
        assert_eq!(timestamp, 1_000);
        assert_eq!(gate, [0.5, 0.75]);
        assert_eq!(out[0], 0.);
        assert_eq!(out[1], 1.);
        assert_eq!(out[JIT_SUBBLOCK_FRAMES * 2], 1.);
        assert!(ring.assemble(42, &mut out).is_none());
    }

    #[test]
    fn render_jit_subblocks_hands_off_assembled_block_on_live_mode_transitions() {
        let mut cfg = NativeBinauralConfigV3 {
            base: native_v2(1, 1),
            flags: TRACKING,
            prediction_us: 0,
        };
        cfg.base.base.size = size_of::<NativeBinauralConfigV3>() as u32;
        cfg.base.base.version = 3;
        let mut stage = unsafe { Stage::new(std::ptr::from_ref(&cfg).cast(), false) }.unwrap();
        let data = packet();
        let mut tap = telemetry::Control::objects(false).producer();

        // Mode 2 (JIT) emits four 120-frame stereo sub-blocks whose concatenation
        // matches the 480-frame assembled buffer.
        stage.live.low_latency_mode.store(2, Ordering::Release);
        assert!(stage.jit_direct_handoff_active());
        let mut jit_out = vec![0.0_f32; 960];
        let mut jit_chunks = Vec::new();
        stage
            .render_jit_subblocks(
                10,
                &[(0, 3, &data, 0)],
                &mut tap,
                false,
                None,
                &mut jit_out,
                |subblock, pcm, gate| {
                    jit_chunks.push((subblock, pcm.to_vec(), gate));
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(jit_chunks.len(), JIT_SUBBLOCK_COUNT);
        let mut concatenated = Vec::with_capacity(960);
        for (idx, (subblock, pcm, _)) in jit_chunks.iter().enumerate() {
            assert_eq!(*subblock, idx);
            assert_eq!(pcm.len(), JIT_SUBBLOCK_FRAMES * 2);
            concatenated.extend_from_slice(pcm);
        }
        assert_eq!(concatenated, jit_out);

        // Simulate a live commit switching 2 -> 1 or 2 -> 0 after the worker
        // observed jit_direct_handoff_active() == true and before
        // render_jit_subblocks() reloads low_latency_mode.
        for (seq, target_mode) in [(11_u64, 1_u32), (12_u64, 0_u32)] {
            stage.live.low_latency_mode.store(2, Ordering::Release);
            assert!(stage.jit_direct_handoff_active());
            stage
                .live
                .low_latency_mode
                .store(target_mode, Ordering::Release);
            let mut assembled = vec![0.0_f32; 960];
            let mut fallback_chunks = Vec::new();
            stage
                .render_jit_subblocks(
                    seq,
                    &[(0, 3, &data, 0)],
                    &mut tap,
                    false,
                    None,
                    &mut assembled,
                    |subblock, pcm, gate| {
                        fallback_chunks.push((subblock, pcm.to_vec(), gate));
                        Ok(())
                    },
                )
                .unwrap();
            assert_eq!(
                fallback_chunks.len(),
                1,
                "mode 2 -> {target_mode} must emit the full 480-frame assembled block instead of dropping it"
            );
            assert_eq!(fallback_chunks[0].0, 0);
            assert_eq!(fallback_chunks[0].1.len(), 960);
            assert_eq!(fallback_chunks[0].1, assembled);
            assert_eq!(fallback_chunks[0].2, stage.last_hptf_gate());
        }
    }

    #[test]
    fn pose_age_reserves_zero_for_missing_samples_and_advances_between_queries() {
        assert_eq!(pose_age_us(0, || panic!("no timestamp")), 0);
        assert_eq!(pose_age_us(10_000, || 10_000), 1);
        assert_eq!(pose_age_us(10_000, || 10_999), 1);
        assert_eq!(pose_age_us(10_000, || 25_700), 15);
    }

    #[test]
    fn malformed_config_is_rejected_consistently_at_all_three_entry_points() {
        let pipe = Handle::new(&native(), 0, 0);
        let live = unsafe { control(pipe.0) }.unwrap();
        let prior = live.settings.read().unwrap();
        let dsp = crate::output_processing::Config::default();
        let reject = |ptr: *const NativeBinauralConfig| {
            let invalid = Handle(unsafe {
                nsp_pipeline_create_binaural_live(2, c"".as_ptr(), 0, ptr, 0, 0, null())
            });
            assert!(invalid.0.is_null());
            assert_eq!(
                unsafe { nsp_pipeline_update_binaural_config(pipe.0, ptr) },
                -1
            );
            let envelope = NativeOutputReloadConfig {
                size: size_of::<NativeOutputReloadConfig>() as u32,
                version: OUTPUT_RELOAD_VERSION,
                dsp: &dsp,
                binaural: ptr,
            };
            let mut prepared = std::ptr::dangling_mut();
            let rc = unsafe {
                nsp_pipeline_prepare_output_reload(
                    pipe.0,
                    std::ptr::from_ref(&envelope).cast(),
                    null(),
                    &mut prepared,
                )
            };
            assert_eq!(rc, ERR_INVALID_BINAURAL_CONFIG);
            assert!(prepared.is_null());
            assert_eq!(live.settings.read(), Some(prior));
        };
        // Only the common header is accessible for unsupported layouts.
        for (size, version) in [(88u64, 2u64), (96, 1), (92, 2), (96, 3), (0, 0)] {
            let header = size | (version << 32);
            reject(std::ptr::from_ref(&header).cast());
        }
        let storage = [0u64; 13];
        reject(storage.as_ptr().cast::<u8>().wrapping_add(1).cast());
        for bad in [native_v2(2, 1), native_v2(1, 2), native_v2(u32::MAX, 0)] {
            reject(bad.ptr());
        }
    }

    #[test]
    fn v1_and_v2_defaults_render_the_same_measured_frontal_response() {
        let v1 = native();
        let v2 = native_v2(1, 1);
        let mut packet = impulses(&[(1, 0.)]);
        packet[20..24].copy_from_slice(&0f32.to_le_bytes());
        packet[24..28].copy_from_slice(&(-1f32).to_le_bytes());
        let render = |ptr| {
            let mut stage = unsafe { Stage::new(ptr, false) }.unwrap();
            let cfg = config(stage.last);
            assert!(matches!(cfg.hybrid.decoder, b::DecoderMode::BiMagLs));
            assert!(!cfg.hybrid.reference && cfg.hybrid.near_field_dvf);
            let mut tap = telemetry::Control::objects(false).producer();
            let mut out = vec![0.; 960];
            stage
                .process(0, &[(0, 1, &packet, 0)], &mut tap, false, None, &mut out)
                .unwrap();
            assert_eq!(stage.engine.metrics().active_direct_objects, 1);
            assert!(out.iter().all(|v| v.is_finite()));
            assert!(out.iter().any(|v| v.abs() > 1e-4));
            // The measured H7 ears are asymmetric even for a frontal source.
            // A symmetric analytic substitution would erase that difference.
            assert!(
                out.chunks_exact(2)
                    .any(|ear| (ear[0] - ear[1]).abs() > 1e-5)
            );
            out
        };
        assert_eq!(render(&v1), render(v2.ptr()));
    }

    #[test]
    fn v2_user_profile_survives_file_removal_and_scalar_updates() {
        use std::{ffi::CString, fs, io::Write};

        let path = std::env::current_exe()
            .unwrap()
            .with_file_name(format!("croksor-{}.sofa", std::process::id()));
        let filename = CString::new(path.to_str().unwrap()).unwrap();
        fs::File::create_new(&path)
            .unwrap()
            .write_all(include_bytes!(
                "../../../binaural-renderer/tests/data/phase0.sofa"
            ))
            .unwrap();
        let mut supplied = native_v2(1, 0);
        supplied.base.sofa = filename.as_ptr();
        let loaded = unsafe { Stage::new(supplied.ptr(), false) };
        fs::remove_file(path).unwrap();
        let mut stage = loaded.unwrap();

        // A fresh request for a now-missing file must fail. The existing
        // stage must continue rendering the profile it prepared earlier.
        let missing = Handle(unsafe {
            nsp_pipeline_create_binaural_live(2, c"".as_ptr(), 0, supplied.ptr(), 0, 0, null())
        });
        assert!(missing.0.is_null());
        let mut update = native_v2(1, 0);
        update.base.radius_mm = 105.;
        update.base.order = 4;
        let words = unsafe { stage.live.prepare_settings(update.ptr()) }.unwrap();
        stage.live.publish_settings(words);
        let mut packet = impulses(&[(1, -1.)]);
        packet[20..28].fill(0);
        let mut out = vec![0.; 960];
        let mut tap = telemetry::Control::objects(false).producer();
        stage
            .process(0, &[(0, 1, &packet, 0)], &mut tap, false, None, &mut out)
            .unwrap();
        assert_eq!(stage.last, words);
        assert_eq!(stage.engine.metrics().active_direct_objects, 1);
        // The six-axis fixture has a known leftward ITD of 15.5 samples
        // at 87.5 mm and a 7:1 pressure ratio. Check both signs and units.
        let mut mass = [0f64; 2];
        let mut moment = [0f64; 2];
        for (i, pair) in out.chunks_exact(2).enumerate() {
            for ear in 0..2 {
                mass[ear] += f64::from(pair[ear]);
                moment[ear] += (i as f64 - 80.) * f64::from(pair[ear]);
            }
        }
        let half_itd = 0.5 * 15.5 * 105. / 87.5;
        for (ear, expected) in [(0, 48. - half_itd), (1, 48. + half_itd)] {
            let arrival = moment[ear] / mass[ear];
            assert!(
                (arrival - expected).abs() < 0.05,
                "ear {ear}: {arrival} vs {expected}"
            );
        }
        assert!((20. * (mass[0] / mass[1] / 7.).log10()).abs() < 0.1);
    }

    #[test]
    fn v2_live_changes_keep_the_prepared_decoder_and_reach_the_renderer() {
        let initial = native_v2(0, 0);
        let pipe = Handle(unsafe {
            nsp_pipeline_create_binaural_live(4, c"".as_ptr(), 0, initial.ptr(), 0, 0, null())
        });
        assert!(!pipe.0.is_null());
        let live = unsafe { control(pipe.0) }.unwrap();
        let initial_cfg = config(live.settings.read().unwrap());
        assert!(matches!(
            initial_cfg.hybrid.decoder,
            b::DecoderMode::MagLsPc
        ));
        assert!(!initial_cfg.hybrid.near_field_dvf && !initial_cfg.hybrid.reference);
        assert_eq!(initial_cfg.sample_rate, 48_000);
        let mut next = native_v2(0, 1);
        next.base.radius_mm = 110.;
        next.base.order = 4;
        next.base.max_direct = 0;
        assert_eq!(
            unsafe { nsp_pipeline_update_binaural_config(pipe.0, next.ptr()) },
            0
        );
        let accepted = live.settings.read().unwrap();
        let h = config(accepted).hybrid;
        assert!(matches!(h.decoder, b::DecoderMode::MagLsPc));
        assert!(h.near_field_dvf);
        assert_eq!((h.hoa_order, h.head_radius_m), (4, 0.110));
        // Both an explicit decoder change and the implicit v1 default are
        // structural changes for a MagLS-PC pipeline.
        let v1 = native();
        let other = native_v2(1, 1);
        for ptr in [std::ptr::from_ref(&v1), other.ptr()] {
            assert_eq!(
                unsafe { nsp_pipeline_update_binaural_config(pipe.0, ptr) },
                -1
            );
            assert_eq!(live.settings.read(), Some(accepted));
        }
        let data = packet();
        assert_eq!(
            unsafe { nsp_pipeline_submit(pipe.0, 0, 3, data.as_ptr(), data.len()) },
            0
        );
        let report = pipe.finish();
        assert!(report.contains(r#""passed":true"#), "{report}");
        let mut metrics = SENTINEL;
        assert_eq!(
            unsafe { nsp_pipeline_binaural_metrics(pipe.0, &mut metrics) },
            0
        );
        assert_eq!(
            (metrics.mode, metrics.direct, metrics.overflow, metrics.beds),
            (1, 0, 2, 1)
        );
        assert!(metrics.ild_db.is_finite() && (-1.0..=1.).contains(&metrics.ic));
    }

    #[test]
    fn mixed_reload_validates_and_discards_before_changing_renderer_dsp_or_ir() {
        use crate::output_processing::Config;
        unsafe extern "C" fn release_block(
            _: *mut c_void,
            _: u64,
            _: *const f32,
            _: u32,
            _: u32,
            _: u32,
            token: *mut c_void,
            release: crate::output_pool::Release,
        ) -> i32 {
            unsafe { release(token) };
            0
        }
        let pipe = Handle::new(&native(), 0, 0);
        let p = pipe.0;
        let core = unsafe { &*p.cast::<Pipeline>() };
        let live = unsafe { control(p) }.unwrap();
        let initial = Config {
            channels: 2,
            master: 1.,
            limiter: 0,
            lookahead_frames: 0,
            ..Config::default()
        };
        assert_eq!(
            unsafe {
                nsp_pipeline_set_native_pool_output(p, &initial, Some(release_block), null_mut())
            },
            0
        );
        let next = Config {
            master: 0.5,
            ..initial
        };
        let mut crossfeed = native_v2(1, 0);
        crossfeed.base.mode = 0;
        crossfeed.base.order = 4;
        crossfeed.base.radius_mm = 95.;
        let crossfeed_words = crossfeed.base.settings(1, 0);
        let legacy_words = native().settings(1, 1);
        let snapshot = ConvolutionSnapshot {
            channels: 2,
            bank: Some(Box::new(
                ConvolverBank::from_impulses(&[Some(&[-1.]), Some(&[0.5])], true, 0.).unwrap(),
            )),
        };
        let prepare = |dsp, settings, ir: &ConvolutionSnapshot| {
            let envelope = NativeOutputReloadConfig {
                size: size_of::<NativeOutputReloadConfig>() as u32,
                version: OUTPUT_RELOAD_VERSION,
                dsp,
                binaural: settings,
            };
            let mut prepared = std::ptr::dangling_mut();
            let rc = unsafe {
                nsp_pipeline_prepare_output_reload(
                    p,
                    std::ptr::from_ref(&envelope).cast(),
                    std::ptr::from_ref(ir).cast(),
                    &mut prepared,
                )
            };
            assert_eq!(prepared.is_null(), rc != 0);
            (rc, prepared)
        };
        assert_eq!(size_of::<NativeOutputReloadConfig>(), 24);
        let short = [8u32, OUTPUT_RELOAD_VERSION];
        let mut out = std::ptr::dangling_mut();
        assert_ne!(
            unsafe {
                nsp_pipeline_prepare_output_reload(p, short.as_ptr().cast(), null(), &mut out)
            },
            0
        );
        assert!(out.is_null());
        let missing_room = NativeBinauralConfig {
            mode: 2,
            ..native()
        };
        let changed_profile = NativeBinauralConfig {
            sofa: c"other.sofa".as_ptr(),
            ..native()
        };
        let other_decoder = native_v2(0, 1);
        for settings in [null(), &missing_room, &changed_profile, other_decoder.ptr()] {
            assert_eq!(
                prepare(&next, settings, &snapshot).0,
                ERR_INVALID_BINAURAL_CONFIG
            );
        }
        let bad_dsp = Config {
            master: f64::NAN,
            ..next
        };
        assert_ne!(prepare(&bad_dsp, crossfeed.ptr(), &snapshot).0, 0);
        let bad_ir = ConvolutionSnapshot {
            channels: 12,
            bank: None,
        };
        assert_eq!(
            prepare(&next, crossfeed.ptr(), &bad_ir).0,
            crate::convolution::ERR_CHANNEL_MISMATCH
        );
        let (rc, discarded) = prepare(&next, crossfeed.ptr(), &snapshot);
        assert_eq!(rc, 0);
        unsafe { nsp_pipeline_discard_output_reload(discarded) };
        assert_eq!(live.settings.read(), legacy_words);

        let (rc, accepted) = prepare(&next, crossfeed.ptr(), &snapshot);
        assert_eq!(rc, 0);
        drop(snapshot);
        // Simulate the writer taking the native sink between prepare and commit.
        let mut sink = core.pool_sink.lock().unwrap().take().unwrap();
        let processor = sink.native.as_mut().unwrap();
        let mut probe = || {
            let mut samples = [0.25; 960];
            for _ in 0..8 {
                samples.fill(0.25);
                processor.process(&mut samples).unwrap();
            }
            [samples[958], samples[959]]
        };
        assert_eq!(probe(), [0.25, 0.25]);
        assert_eq!(live.settings.read(), legacy_words);
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(accepted) }, 0);
        assert_eq!(live.settings.read(), crossfeed_words);
        let [left, right] = probe();
        assert!((left + 0.125).abs() < 1e-5 && (right - 0.0625).abs() < 1e-5);
        assert_ne!(prepare(&initial, &native(), &bad_ir).0, 0);
        assert_eq!(live.settings.read(), crossfeed_words);
        assert_eq!(probe(), [left, right]);

        // Competing control callers may finish in either order. The last
        // committed DSP, IR and renderer settings must come from one request.
        let wet = ConvolutionSnapshot {
            channels: 2,
            bank: Some(Box::new(
                ConvolverBank::from_impulses(&[Some(&[-1.]), Some(&[0.5])], true, 0.).unwrap(),
            )),
        };
        let dry = ConvolutionSnapshot {
            channels: 2,
            bank: None,
        };
        for _ in 0..8 {
            let (rc_a, a) = prepare(&next, crossfeed.ptr(), &wet);
            let (rc_b, b) = prepare(&initial, &native(), &dry);
            assert_eq!((rc_a, rc_b), (0, 0));
            let barrier = std::sync::Barrier::new(2);
            let a = a as usize;
            thread::scope(|scope| {
                let worker = scope.spawn(|| {
                    barrier.wait();
                    // The scoped thread exclusively consumes the first handle.
                    unsafe { nsp_pipeline_commit_output_reload(a as *mut c_void) }
                });
                barrier.wait();
                assert_eq!(unsafe { nsp_pipeline_commit_output_reload(b) }, 0);
                assert_eq!(worker.join().unwrap(), 0);
            });
            let settings = live.settings.read();
            let expected = if settings == crossfeed_words {
                [left, right]
            } else {
                assert_eq!(settings, legacy_words);
                [0.25, 0.25]
            };
            for (actual, expected) in probe().into_iter().zip(expected) {
                assert!((actual - expected).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn binaural_true_peak_at_native_pool_output_includes_intersample_peaks() {
        use crate::output_processing::{
            Config,
            tests::{GAIN_LOCK, reference_stereo_peak_4x},
        };
        unsafe extern "C" fn capture(
            ctx: *mut c_void,
            _: u64,
            samples: *const f32,
            frames: u32,
            channels: u32,
            _: u32,
            token: *mut c_void,
            release: crate::output_pool::Release,
        ) -> i32 {
            // Single writer. The test reads only after finish joins the writer.
            let pcm = unsafe { &mut *ctx.cast::<Vec<f32>>() };
            let count = frames as usize * 2;
            let ok = channels == 2 && count <= pcm.capacity() - pcm.len();
            if ok {
                pcm.extend_from_slice(unsafe { std::slice::from_raw_parts(samples, count) });
            }
            if !token.is_null() {
                unsafe { release(token) };
            }
            if ok { 0 } else { -1 }
        }

        let _guard = GAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::limiter_control::set_gain(0.);
        let mut data = impulses(&[(2, 0.), (4, 0.)]);
        // Equal front beds leave the crossfeed side signal exactly zero. The
        // raw sample peak stays below -1 dBFS while the 12 kHz true peak is hot.
        for (i, sample) in data[64..].chunks_exact_mut(4).enumerate() {
            sample.copy_from_slice(&if i % 4 < 2 { 0.84_f32 } else { -0.84 }.to_le_bytes());
        }
        for limiter in [0, 1] {
            let mut pcm = Vec::<f32>::with_capacity(2 * 96_000);
            let pipe = Handle::new(
                &NativeBinauralConfig {
                    mode: 0,
                    ..native()
                },
                0,
                0,
            );
            let dsp = Config {
                channels: 2,
                limiter,
                ceiling: 10.0_f64.powf(-1. / 20.),
                ..Config::default()
            };
            unsafe {
                assert_eq!(
                    nsp_pipeline_set_native_pool_output(
                        pipe.0,
                        &dsp,
                        Some(capture),
                        std::ptr::from_mut(&mut pcm).cast()
                    ),
                    0
                );
                assert_eq!(
                    nsp_pipeline_submit(pipe.0, 0, 2, data.as_ptr(), data.len()),
                    0
                );
            }
            let report = pipe.finish();
            assert!(report.contains(r#""passed":true"#), "{report}");
            assert!(pcm.len() >= 2 * 480);
            assert!(pcm.iter().all(|x| x.abs() < dsp.ceiling as f32));
            for peak in reference_stereo_peak_4x(&pcm) {
                if limiter == 0 {
                    assert!(peak > 1.15, "unlimited reference peak {peak}");
                } else {
                    let dbtp = 20. * peak.log10();
                    assert!(
                        (-1.5..=-1.).contains(&dbtp),
                        "native stereo peak {dbtp:.6} dBTP"
                    );
                }
            }
        }
    }

    #[test]
    fn backend_returns_stereo_in_both_layouts_and_preserves_raw_position() {
        let stage = unsafe { Stage::new(&native(), false) }.unwrap();
        let mut backend = Backend::Binaural(Box::new(stage));
        assert_eq!((backend.layout().id, backend.channels()), ("2.0", 2));
        assert!(!backend.is_lira());
        let data = packet();
        let mut tap = telemetry::Control::objects(true).producer();
        let mut out = vec![f32::NAN; 960];
        assert!(
            backend
                .process_into(0, 3, &data, &mut tap, &mut out[..959])
                .is_err()
        );
        assert!(out.iter().all(|x| x.is_nan()));
        let planar = backend
            .process_into(0, 3, &data, &mut tap, &mut out)
            .unwrap()
            .unwrap();
        assert_eq!(planar.len(), out.len());
        assert!(out.iter().all(|v| v.is_finite()));
        for (i, pair) in out.chunks_exact(2).enumerate() {
            assert_eq!(pair, [planar[i], planar[480 + i]]);
        }
        for ear in planar.chunks_exact(480) {
            assert!(ear.iter().any(|v| v.abs() > 1e-4));
        }
        assert_ne!(&planar[..480], &planar[480..]);
        let Backend::Binaural(stage) = &backend else {
            unreachable!()
        };
        assert_eq!(stage.ingest.states[0].position, Some([-0.25, -0.125, -0.5]));
        let tail_frames = stage.engine.tail_frames();
        let tail = backend.finish().unwrap();
        assert_eq!(tail.len(), tail_frames * 2);
        assert!(tail.iter().all(|v| v.is_finite()));
        let mapping = backend.mapping();
        assert_eq!(
            (mapping.frames, mapping.max_dynamic, mapping.max_static),
            (480, 2, 1)
        );
    }

    #[test]
    fn create_rejects_bad_headers_flags_and_profile_paths() {
        let cfg = native();
        let create = |capacity, path, record, config, unified, profile| unsafe {
            nsp_pipeline_create_binaural_live(
                capacity,
                path,
                record,
                config,
                unified,
                profile,
                null(),
            )
        };
        let path = c"".as_ptr();
        assert!(create(2, null(), 0, &cfg, 0, 0).is_null());
        assert!(create(2, path, 0, null(), 0, 0).is_null());
        let legacy_header = 8u64 | (1 << 32);
        let short = std::ptr::from_ref(&legacy_header).cast();
        assert!(create(2, path, 0, short, 0, 0).is_null());
        for (capacity, record, unified, profile) in [
            (0, 0, 0, 0),
            (257, 0, 0, 0),
            (2, 2, 0, 0),
            (2, 0, 2, 0),
            (2, 0, 0, 1),
            (2, 0, 1, 2),
        ] {
            assert!(create(capacity, path, record, &cfg, unified, profile).is_null());
        }
        for bad in [
            NativeBinauralConfig {
                version: 99,
                ..native()
            },
            NativeBinauralConfig {
                mode: 2,
                ..native()
            },
            NativeBinauralConfig {
                radius_mm: f32::NAN,
                ..native()
            },
            NativeBinauralConfig {
                sofa: c"relative.sofa".as_ptr(),
                ..native()
            },
            NativeBinauralConfig {
                sofa: cr"\\localhost\share\invalid.sofa".as_ptr(),
                ..native()
            },
        ] {
            assert!(create(2, path, 0, &bad, 0, 0).is_null());
        }
    }

    #[test]
    fn measured_room_renders_each_brir_channel_and_reloads_without_file_access() {
        use std::{ffi::CString, fs, io::Write};

        // A one-frame, four-channel float WAV with distinct LL, LR, RL, RR gains.
        let mut wav = b"RIFF".to_vec();
        wav.extend(52u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(3u16.to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(48_000u32.to_le_bytes());
        wav.extend((48_000u32 * 16).to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(32u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(16u32.to_le_bytes());
        for gain in [0.5f32, 0.25, -0.125, 0.75] {
            wav.extend(gain.to_le_bytes());
        }

        let exe = std::env::current_exe().unwrap();
        let mut stage = None;
        for extension in ["txt", "wav"] {
            let path = exe.with_file_name(format!("brir-{}.{}", std::process::id(), extension));
            let filename = CString::new(path.to_str().unwrap()).unwrap();
            fs::File::create_new(&path)
                .unwrap()
                .write_all(&wav)
                .unwrap();
            let cfg = NativeBinauralConfig {
                mode: 2,
                brir: filename.as_ptr(),
                ..native()
            };
            let result = unsafe { Stage::new(&cfg, false) };
            let pipe = Handle(unsafe {
                nsp_pipeline_create_binaural_live(2, c"".as_ptr(), 0, &cfg, 0, 0, null())
            });
            fs::remove_file(path).unwrap();
            if extension == "txt" {
                assert!(result.is_err());
                assert!(pipe.0.is_null());
                continue;
            }
            stage = Some(result.unwrap());
            assert!(!pipe.0.is_null());
            let brir = NativeBinauralConfig {
                mode: 2,
                ..native()
            };
            assert_eq!(
                unsafe { nsp_pipeline_update_binaural_config(pipe.0, &native()) },
                0
            );
            assert_eq!(
                unsafe { nsp_pipeline_update_binaural_config(pipe.0, &brir) },
                0
            );
        }

        let mut backend = Backend::Binaural(Box::new(stage.unwrap()));
        let data = impulses(&[(2, 0.), (4, 0.)]);
        let mut tap = telemetry::Control::objects(true).producer();
        let mut out = vec![0.; 960];
        backend
            .process_into(0, 2, &data, &mut tap, &mut out)
            .unwrap();
        for (i, pair) in out.chunks_exact(2).enumerate() {
            // The matrix is causal. Account for the shared 1 ms renderer
            // reference without altering the distance between input pulses.
            let expected = match i {
                128 => [0.125, 0.0625],
                268 => [-0.03125, 0.1875],
                _ => [0., 0.],
            };
            assert_eq!(pair, expected, "frame {i}");
        }
    }

    const SENTINEL: NativeBinauralMetrics = NativeBinauralMetrics {
        direct: 9,
        overflow: 8,
        beds: 7,
        fading: 6,
        age_us: 5,
        ild_db: 4.,
        ic: 3.,
        mode: 2,
    };

    #[test]
    fn controls_reject_null_and_speaker_handles_and_aoip_rejects_headphones() {
        let speaker = Handle(unsafe {
            nsp_pipeline_create_live(480, 2, 714, 0, 1., null(), c"".as_ptr(), 0)
        });
        assert!(!speaker.0.is_null());
        let core = unsafe { &*speaker.0.cast::<Pipeline>() };
        assert!(core.validate_aoip_layout(12).is_ok());
        assert!(core.validate_aoip_layout(2).is_err());
        for p in [null_mut(), speaker.0] {
            let mut metrics = SENTINEL;
            unsafe {
                assert_eq!(nsp_pipeline_set_head_pose(p, &b::HeadPose::default()), -1);
                assert_eq!(nsp_pipeline_update_binaural_config(p, &native()), -1);
                assert_eq!(nsp_pipeline_binaural_metrics(p, &mut metrics), -1);
            }
            assert_eq!(metrics, SENTINEL);
        }
        let pipe = Handle::new(&native(), 0, 0);
        let headphones = unsafe { &*pipe.0.cast::<Pipeline>() };
        assert_eq!(headphones.layout.channels, 2);
        assert!(!headphones.notebook_post);
        assert!(headphones.validate_aoip_layout(2).is_err());
    }

    #[test]
    fn rejected_updates_preserve_pose_and_config_until_the_next_render() {
        let pipe = Handle::new(
            &NativeBinauralConfig {
                mode: 0,
                ..native()
            },
            0,
            0,
        );
        let p = pipe.0;
        let pose = b::HeadPose {
            timestamp_ns: qpc_ns().saturating_sub(2_000_000),
            flags: 3,
            pos_xyz_m: [0.01, 0.02, -0.03],
            ..Default::default()
        };
        let mut metrics = SENTINEL;
        let cfg = native();
        unsafe {
            assert_eq!(nsp_pipeline_binaural_metrics(p, &mut metrics), -1);
            assert_eq!(metrics, SENTINEL);
            assert_eq!(nsp_pipeline_set_head_pose(p, &pose), 0);
            assert_eq!(nsp_pipeline_update_binaural_config(p, &cfg), 0);
            assert_eq!(nsp_pipeline_set_head_pose(p, null()), -1);
            assert_eq!(nsp_pipeline_update_binaural_config(p, null()), -1);
            assert_eq!(nsp_pipeline_binaural_metrics(p, null_mut()), -1);
            let short = 8u64 | (1 << 32);
            assert_eq!(
                nsp_pipeline_update_binaural_config(p, std::ptr::from_ref(&short).cast()),
                -1
            );
            for bad in [
                b::HeadPose {
                    quat_xyzw: [0.; 4],
                    ..pose
                },
                b::HeadPose {
                    quat_xyzw: [f32::NAN; 4],
                    ..pose
                },
                b::HeadPose {
                    pos_xyz_m: [f32::INFINITY; 3],
                    ..pose
                },
                b::HeadPose {
                    timestamp_ns: u64::MAX,
                    ..pose
                },
                b::HeadPose {
                    timestamp_ns: pose.timestamp_ns - 1,
                    ..pose
                },
                b::HeadPose { flags: 8, ..pose },
            ] {
                assert_eq!(nsp_pipeline_set_head_pose(p, &bad), -1);
            }
            for bad in [
                NativeBinauralConfig {
                    mode: 2,
                    ..native()
                },
                NativeBinauralConfig {
                    mode: 3,
                    ..native()
                },
                NativeBinauralConfig {
                    order: 5,
                    ..native()
                },
                NativeBinauralConfig {
                    match_loudness: 2,
                    ..native()
                },
                NativeBinauralConfig {
                    max_direct: 65,
                    ..native()
                },
                NativeBinauralConfig {
                    cutoff: f32::INFINITY,
                    ..native()
                },
                NativeBinauralConfig {
                    sofa: c"changed.sofa".as_ptr(),
                    ..native()
                },
                NativeBinauralConfig {
                    brir: c"changed.wav".as_ptr(),
                    ..native()
                },
            ] {
                assert_eq!(nsp_pipeline_update_binaural_config(p, &bad), -1);
            }
            let live = control(p).unwrap();
            assert_eq!(live.pose.load(), pose);
            assert_eq!(live.settings.read(), cfg.settings(1, 1));
            let data = packet();
            assert_eq!(nsp_pipeline_submit(p, 0, 3, data.as_ptr(), data.len()), 0);
        }
        let report = pipe.finish();
        assert!(report.contains(r#""passed":true"#), "{report}");
        assert!(report.contains(r#""renderer":"binaural""#));
        assert!(report.contains(r#""rendererDelayFrames":48,"#));
        assert!(report.contains(r#""outputChannels":2"#));
        let snapshot = unsafe { control(p) }.unwrap().metrics.read().unwrap();
        assert_eq!(snapshot[4], pose.timestamp_ns);
        let before_us = (qpc_ns() - pose.timestamp_ns) / 1000;
        assert_eq!(unsafe { nsp_pipeline_binaural_metrics(p, &mut metrics) }, 0);
        let after_us = (qpc_ns() - pose.timestamp_ns) / 1000;
        assert!((before_us..=after_us).contains(&metrics.age_us));
        assert_eq!(
            (metrics.mode, metrics.direct, metrics.overflow, metrics.beds),
            (1, 1, 1, 1)
        );
        assert!(metrics.age_us >= 2000);
        assert!(metrics.ild_db.is_finite() && (-1.0..=1.).contains(&metrics.ic));
    }

    #[test]
    fn unified_full_and_compact_profiles_render_the_same_scene() {
        let data = packet();
        let render = |profile| {
            let pipe = Handle::new(&native(), 1, profile);
            let input = unsafe { nsp_pipeline_input(pipe.0, 0) };
            assert!(!input.is_null());
            assert_eq!(
                unsafe {
                    nsp_pipeline_submit_input_leased(input, 0, 3, data.as_ptr(), data.len(), 0, 1)
                },
                0
            );
            let report = pipe.finish();
            assert!(report.contains(r#""passed":true"#), "{report}");
            assert!(report.contains(r#""inputPacketsConsumed":1"#), "{report}");
            let mut metrics = std::mem::MaybeUninit::uninit();
            assert_eq!(
                unsafe { nsp_pipeline_binaural_metrics(pipe.0, metrics.as_mut_ptr()) },
                0
            );
            unsafe { metrics.assume_init() }
        };
        let full = render(0);
        assert_eq!(
            (full.direct, full.overflow, full.beds, full.age_us),
            (1, 1, 1, 0)
        );
        assert_eq!(render(1), full);
    }

    #[test]
    fn prepare_reload_returns_typed_error_codes_for_profile_failures() {
        let pipe = Handle::new(&native(), 0, 0);
        let live = unsafe { control(pipe.0) }.unwrap();
        let dsp = crate::output_processing::Config::default();
        let dir = std::env::temp_dir().join(format!(
            "merula-binaural-reload-errors-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let make_wav = |channels: u16, frames: usize| -> Vec<u8> {
            let block_align = channels * 4;
            let data_bytes = (frames * usize::from(block_align)) as u32;
            let mut wav = Vec::with_capacity(44 + data_bytes as usize);
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
            wav.extend_from_slice(b"WAVEfmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
            wav.extend_from_slice(&channels.to_le_bytes());
            wav.extend_from_slice(&48_000u32.to_le_bytes());
            wav.extend_from_slice(&(48_000u32 * u32::from(block_align)).to_le_bytes());
            wav.extend_from_slice(&block_align.to_le_bytes());
            wav.extend_from_slice(&32u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&data_bytes.to_le_bytes());
            for frame in 0..frames {
                let sample = if frame == 0 { 1.0f32 } else { 0.0f32 };
                for _ in 0..channels {
                    wav.extend_from_slice(&sample.to_le_bytes());
                }
            }
            wav
        };

        let missing_sofa = dir.join("missing.sofa");
        let oversized_sofa = dir.join("oversized.sofa");
        std::fs::File::create(&oversized_sofa)
            .unwrap()
            .set_len(nsp_binaural::profile_file::MAX_PROFILE_BYTES + 1)
            .unwrap();
        let corrupt_sofa = dir.join("corrupt.sofa");
        std::fs::write(&corrupt_sofa, b"not a valid sofa file").unwrap();

        let missing_brir = dir.join("missing.wav");
        let oversized_brir = dir.join("oversized.wav");
        std::fs::File::create(&oversized_brir)
            .unwrap()
            .set_len(nsp_binaural::profile_file::MAX_PROFILE_BYTES + 1)
            .unwrap();
        let four_ch_brir = dir.join("matrix4.wav");
        std::fs::write(&four_ch_brir, make_wav(4, 16)).unwrap();
        let two_ch_brir = dir.join("stereo.wav");
        std::fs::write(&two_ch_brir, make_wav(2, 16)).unwrap();
        let zero_ch_brir = dir.join("zero_ch.wav");
        std::fs::write(&zero_ch_brir, make_wav(0, 16)).unwrap();
        let too_many_ch_brir = dir.join("channels33.wav");
        std::fs::write(&too_many_ch_brir, make_wav(33, 16)).unwrap();
        let corrupt_brir = dir.join("corrupt.wav");
        std::fs::write(&corrupt_brir, b"not a valid wav file").unwrap();

        let check = |sofa: Option<&std::path::Path>,
                     brir: Option<&std::path::Path>,
                     decay_trim_s: Option<f32>,
                     expected_code: i32| {
            let sofa_c = sofa.map(|p| std::ffi::CString::new(p.to_str().unwrap()).unwrap());
            let brir_c = brir.map(|p| std::ffi::CString::new(p.to_str().unwrap()).unwrap());
            let base_v3 = NativeBinauralConfigV3 {
                base: NativeBinauralConfigV2 {
                    base: NativeBinauralConfig {
                        size: if decay_trim_s.is_some() {
                            size_of::<NativeBinauralConfigV4>() as u32
                        } else {
                            size_of::<NativeBinauralConfigV3>() as u32
                        },
                        version: if decay_trim_s.is_some() { 4 } else { 3 },
                        sofa: sofa_c.as_ref().map_or(null(), |s| s.as_ptr()),
                        brir: brir_c.as_ref().map_or(null(), |s| s.as_ptr()),
                        ..native()
                    },
                    decoder: 1,
                    near_field_dvf: 1,
                },
                flags: REPLACE_PROFILES,
                prediction_us: 0,
            };
            let cfg_v4 = NativeBinauralConfigV4 {
                base: base_v3,
                decay_trim_s: decay_trim_s.unwrap_or(0.0),
                reserved: 0,
            };
            let cfg_ptr: *const NativeBinauralConfig = if decay_trim_s.is_some() {
                std::ptr::from_ref(&cfg_v4).cast()
            } else {
                std::ptr::from_ref(&cfg_v4.base).cast()
            };
            let err = unsafe { live.prepare_reload(cfg_ptr) }
                .err()
                .expect("expected prepare_reload failure");
            assert_eq!(err.code, expected_code, "message: {}", err.message);
            assert!(!err.message.is_empty());

            let envelope = NativeOutputReloadConfig {
                size: size_of::<NativeOutputReloadConfig>() as u32,
                version: OUTPUT_RELOAD_VERSION,
                dsp: &dsp,
                binaural: cfg_ptr,
            };
            let mut prepared = std::ptr::dangling_mut();
            let rc = unsafe {
                nsp_pipeline_prepare_output_reload(
                    pipe.0,
                    std::ptr::from_ref(&envelope).cast(),
                    null(),
                    &mut prepared,
                )
            };
            assert_eq!(rc, expected_code);
            assert!(prepared.is_null());
        };

        check(
            Some(&missing_sofa),
            None,
            None,
            ERR_BINAURAL_SOFA_READ_FAILED,
        );
        check(
            Some(&oversized_sofa),
            None,
            None,
            ERR_BINAURAL_SOFA_TOO_LARGE,
        );
        check(
            Some(&corrupt_sofa),
            None,
            None,
            ERR_BINAURAL_SOFA_PARSE_FAILED,
        );
        check(
            None,
            Some(&missing_brir),
            None,
            ERR_BINAURAL_BRIR_READ_FAILED,
        );
        check(
            None,
            Some(&oversized_brir),
            None,
            ERR_BINAURAL_BRIR_TOO_LARGE,
        );
        check(
            None,
            Some(&four_ch_brir),
            Some(0.25),
            ERR_BINAURAL_BRIR_DECAY_TRIM_UNSUPPORTED,
        );
        check(
            None,
            Some(&two_ch_brir),
            None,
            ERR_BINAURAL_BRIR_INVALID_CHANNELS,
        );
        check(
            None,
            Some(&zero_ch_brir),
            None,
            ERR_BINAURAL_BRIR_INVALID_CHANNELS,
        );
        check(
            None,
            Some(&too_many_ch_brir),
            None,
            ERR_BINAURAL_BRIR_INVALID_CHANNELS,
        );
        check(
            None,
            Some(&corrupt_brir),
            None,
            ERR_BINAURAL_BRIR_PARSE_FAILED,
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn classify_engine_error_maps_decoded_size_overflow_to_too_large() {
        let sofa_decoded = classify_engine_error(b::BinauralError::SofaLoadFailed(
            "Data.IR exceeds the decoded SOFA size limit".into(),
        ));
        assert_eq!(sofa_decoded.code, ERR_BINAURAL_SOFA_TOO_LARGE);

        let sofa_resampled = classify_engine_error(b::BinauralError::SofaLoadFailed(
            "Data.IR exceeds the resampled SOFA size limit".into(),
        ));
        assert_eq!(sofa_resampled.code, ERR_BINAURAL_SOFA_TOO_LARGE);

        let brir_decoded = classify_engine_error(b::BinauralError::BrirLoadFailed(
            "Decoded BRIR exceeds the decoded size limit".into(),
        ));
        assert_eq!(brir_decoded.code, ERR_BINAURAL_BRIR_TOO_LARGE);

        let brir_resampled = classify_engine_error(b::BinauralError::BrirLoadFailed(
            "Resampled BRIR exceeds the decoded size limit".into(),
        ));
        assert_eq!(brir_resampled.code, ERR_BINAURAL_BRIR_TOO_LARGE);

        let brir_mib = classify_engine_error(b::BinauralError::BrirLoadFailed(
            "Decoded BRIR exceeds 128 MiB".into(),
        ));
        assert_eq!(brir_mib.code, ERR_BINAURAL_BRIR_TOO_LARGE);

        let sofa_parse = classify_engine_error(b::BinauralError::SofaLoadFailed(
            "Unsupported SOFA convention".into(),
        ));
        assert_eq!(sofa_parse.code, ERR_BINAURAL_SOFA_PARSE_FAILED);

        let brir_parse = classify_engine_error(b::BinauralError::BrirLoadFailed(
            "Invalid BRIR header".into(),
        ));
        assert_eq!(brir_parse.code, ERR_BINAURAL_BRIR_PARSE_FAILED);
    }
}

#[cfg(test)]
#[path = "phase2_realtime.rs"]
mod phase2_realtime;

#[cfg(test)]
#[path = "phase2_profiles.rs"]
mod phase2_profiles;
