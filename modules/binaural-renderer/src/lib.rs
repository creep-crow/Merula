#![forbid(unsafe_code)]
use std::sync::Arc;
mod assets;
pub mod brir;
pub mod brir_profile;
mod calibration;
mod correction;
pub mod crossfeed;
#[cfg(test)]
#[path = "../tests/support/diffuse_power.rs"]
mod diffuse_power;
pub mod direct_path;
mod drr_comp;
mod dtf;
mod dvf;
mod glide;
pub mod hoa_bus;
mod hoa_fir;
mod hoa_input;
pub mod hptf;
pub mod hrtf;
pub mod json;
mod mesh;
pub mod metrics;
mod mixer;
pub mod nupols;
pub mod pose;
pub mod profile_file;
pub mod room;
mod rotation;
mod routing;
pub mod scene;
mod shared_correction;
pub mod sofa;
pub mod sofa_library;
mod solver;
mod transfer;
pub mod upsample;
pub mod wav;
pub use brir_profile::{BrirCompensation, ReferencePlane};
pub use drr_comp::{
    DRR_COMP_PLAN_WORDS, DrrCompPlan, DrrCompPreview, prepare_drr_comp, preview_drr_fr_comp,
};
pub use dtf::CommonTransferFunction;
pub use hrtf::Kernel;
pub use pose::*;
pub use room::{ROOM_PLAN_WORDS, RoomPlan, prepare_room};
pub use scene::*;
pub use sofa::Provenance;
pub use transfer::ActiveTransfer;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinauralMode {
    ReferenceCrossfeed = 0,
    DynamicHybridSpatial = 1,
    MeasuredControlRoomBrir = 2,
}

/// Decoder selection is structural. Both supported orders are prepared before
/// playback, but the single and bilateral layouts require different histories.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DecoderMode {
    MagLsPc,
    #[default]
    BiMagLs,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CrossfeedConfig {
    pub angle_deg: f32,
    pub feed_db: f32,
    pub lowpass_hz: f32,
    pub itd_us: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HybridSpatialConfig {
    pub max_direct_objects: usize,
    pub hoa_order: u8,
    pub decoder: DecoderMode,
    /// Explicit analytic reference for offline comparisons. A caller-supplied
    /// SOFA file always takes priority, including any errors encountered.
    pub reference: bool,
    pub head_radius_m: f32,
    pub near_field_dvf: bool,
    pub externalization: f32,
    pub rt60_mid_s: f32,
    pub room_dims_m: [f32; 3],
    pub drr_front_protect_db: f32,
    pub drr_fr_comp: f32,
    pub preference_tilt_db_per_oct: f32,
    pub lfe_gain_db: f32,
    pub sofa_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BrirConfig {
    pub brir_path: Option<String>,
    pub decay_trim_s: Option<f32>,
    pub lfe_gain_db: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BinauralConfig {
    pub sample_rate: u32,
    pub block_frames: usize,
    pub mode: BinauralMode,
    pub equal_loudness_match: bool,
    pub crossfeed: CrossfeedConfig,
    pub hybrid: HybridSpatialConfig,
    pub brir: BrirConfig,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BinauralMetrics {
    pub active_direct_objects: u32,
    pub overflow_hoa_objects: u32,
    pub active_bed_channels: u32,
    /// Age at a caller-supplied QPC time, zero for untimed or inactive poses.
    pub head_pose_age_us: u64,
    pub mode_xfade_active: bool,
    /// Prepared frontal profile delay, right minus left. This is not an
    /// estimator of the ITD of the current (possibly multi-source) programme.
    pub measured_itd_us_front: f32,
    pub measured_ild_db: f32,
    pub measured_ic: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BinauralError {
    InvalidConfig(String),
    /// The parametric room path was asked to leave its declared physical
    /// domain. Callers must preserve the dry path and submit no wet state.
    UnsupportedDomain,
    InvalidFrameLength {
        expected: usize,
        got: usize,
    },
    NonFiniteInput,
    InvalidRoomResponse,
    InvalidScene,
    SofaLoadFailed(String),
    BrirLoadFailed(String),
}

const MODE2_MIN_RT60_S: f32 = 0.1;
const MODE2_MAX_RT60_S: f32 = 0.8;
const MODE2_MIN_DIM_M: f32 = 2.5;
const MODE2_MAX_DIM_M: f32 = 12.0;
const MODE2_MIN_VOLUME_M3: f32 = 30.0;
const MODE2_MAX_VOLUME_M3: f32 = 250.0;

fn mode2_domain_valid(h: &HybridSpatialConfig) -> bool {
    h.rt60_mid_s.is_finite()
        && (MODE2_MIN_RT60_S..=MODE2_MAX_RT60_S).contains(&h.rt60_mid_s)
        && h.room_dims_m
            .iter()
            .all(|x| x.is_finite() && (MODE2_MIN_DIM_M..=MODE2_MAX_DIM_M).contains(x))
        && {
            let [w, d, hgt] = h.room_dims_m;
            let volume = w * d * hgt;
            volume.is_finite() && (MODE2_MIN_VOLUME_M3..=MODE2_MAX_VOLUME_M3).contains(&volume)
        }
}

/// Control-thread prepared HRTF dataset (DTF-equalized, minimum-phase HRIR + pure ITD table).
pub trait HrtfProvider: Send + Sync {
    fn sample_rate(&self) -> u32;
    fn min_phase_taps(&self) -> usize;

    fn lookup_dtf_min_phase(
        &self,
        azimuth_rad: f32,
        elevation_rad: f32,
        head_radius_m: f32,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> f32;

    /// Delay-only lookup in seconds, right minus left.
    ///
    /// Providers with a cheaper delay-only path can override this to avoid
    /// interpolating minimum-phase DTF taps when only the ITD is needed.
    fn lookup_itd_seconds(&self, azimuth_rad: f32, elevation_rad: f32, head_radius_m: f32) -> f32 {
        let mut out_l = [0.0_f32; hrtf::TAPS];
        let mut out_r = [0.0_f32; hrtf::TAPS];
        let taps = self.min_phase_taps().clamp(1, hrtf::TAPS);
        self.lookup_dtf_min_phase(
            azimuth_rad,
            elevation_rad,
            head_radius_m,
            &mut out_l[..taps],
            &mut out_r[..taps],
        )
    }

    fn magls_decoder_matrix(&self, order: u8) -> Option<&[f32]>;
}

/// Parametric near-field Distance Variation Function (Spagnol 2017 low-order IIR shelf).
pub trait NearFieldDvf: Send {
    fn reset(&mut self);
    fn process_inplace(
        &mut self,
        distance_m: f32,
        azimuth_rad: f32,
        left: &mut [f32],
        right: &mut [f32],
    );
}

/// Path C decoupled early-reflection (SDN) + diffuse late-reverb (FDN/DVN) engine.
pub trait RoomReverbEngine: Send {
    fn reset(&mut self);
    fn tail_frames(&self) -> usize;
    fn process_add(
        &mut self,
        scene: &SceneFrame<'_>,
        pose: &HeadPose,
        out_l: &mut [f32],
        out_r: &mut [f32],
    );
}

impl Default for BinauralConfig {
    fn default() -> Self {
        Self {
            sample_rate: SAMPLE_RATE_HZ,
            block_frames: 480,
            mode: BinauralMode::DynamicHybridSpatial,
            equal_loudness_match: true,
            crossfeed: CrossfeedConfig {
                angle_deg: 30.,
                feed_db: -4.5,
                lowpass_hz: 700.,
                itd_us: 220.,
            },
            hybrid: HybridSpatialConfig {
                max_direct_objects: 16,
                hoa_order: 3,
                decoder: DecoderMode::BiMagLs,
                reference: false,
                head_radius_m: 0.0875,
                near_field_dvf: true,
                externalization: 0.65,
                rt60_mid_s: 0.28,
                room_dims_m: [4.2, 5., 2.8],
                drr_front_protect_db: 3.,
                drr_fr_comp: 0.,
                preference_tilt_db_per_oct: 0.,
                lfe_gain_db: 0.,
                sofa_path: None,
            },
            brir: BrirConfig {
                brir_path: None,
                decay_trim_s: None,
                lfe_gain_db: 0.,
            },
        }
    }
}
impl BinauralConfig {
    /// Use the symmetric analytic head for repeatable physical controls.
    pub fn reference() -> Self {
        let mut cfg = Self::default();
        cfg.hybrid.reference = true;
        cfg.hybrid.near_field_dvf = false;
        cfg.hybrid.drr_fr_comp = 0.;
        cfg.hybrid.preference_tilt_db_per_oct = 0.;
        cfg
    }

    pub fn valid(&self) -> bool {
        let c = &self.crossfeed;
        let h = &self.hybrid;
        self.sample_rate == 48000
            && (1..=4096).contains(&self.block_frames)
            && (15.0..=45.).contains(&c.angle_deg)
            && (-12.0..=0.).contains(&c.feed_db)
            && (400.0..=1500.).contains(&c.lowpass_hz)
            && (0.0..=400.).contains(&c.itd_us)
            && h.max_direct_objects <= 64
            && matches!(h.hoa_order, 3 | 4)
            && (0.070..=0.110).contains(&h.head_radius_m)
            && (0.0..=1.).contains(&h.externalization)
            && if h.reference {
                (MODE2_MIN_RT60_S..=MODE2_MAX_RT60_S).contains(&h.rt60_mid_s)
                    && h.room_dims_m
                        .iter()
                        .all(|x| (1.0..=MODE2_MAX_DIM_M).contains(x))
            } else {
                mode2_domain_valid(h)
            }
            && (0.0..=24.).contains(&h.drr_front_protect_db)
            && h.drr_fr_comp.is_finite()
            && (0.0..=1.).contains(&h.drr_fr_comp)
            && h.preference_tilt_db_per_oct.is_finite()
            && (-1.2..=0.6).contains(&h.preference_tilt_db_per_oct)
            && (-24.0..=10.).contains(&h.lfe_gain_db)
            && (-24.0..=10.).contains(&self.brir.lfe_gain_db)
            && self
                .brir
                .decay_trim_s
                .is_none_or(|t| t.is_finite() && t >= 0.)
    }
}
const MAX_SCENE_OBJECTS: usize = 8 * (MAX_DYNAMIC_OBJECTS + MAX_BED_CHANNELS);
const MAX_PCM: f32 = 1e10;
const MAX_GAIN: f32 = 1e6;

// Flush subnormal inputs before applying gain and avoid generating
// new subnormals on attenuation. Compare magnitude bits so the checks
// themselves avoid arithmetic on subnormal values.
const PCM_FLOOR: f32 = f32::MIN_POSITIVE;
// An internal floor 72 dB below the least normal input prevents dying
// recurrences from feeding subnormals to whole FIR and HOA banks.
const STATE_FLOOR: f32 = PCM_FLOOR * (SPATIAL_SCALE / 4096.);
// A single gain domain spans the direct and HOA paths, including pending
// arrivals. This exact power of two keeps quiet normal samples away from
// gradual underflow inside FFTs and multi-tap filters. Max validated input
// is 1e10 * 1e6 per source, before scaling. Undo only after both buses drain.
const SPATIAL_SCALE: f32 = (1_u32 << 24) as f32;

#[inline]
fn audible_gain(gain: f32) -> f32 {
    if gain.abs().to_bits() < PCM_FLOOR.to_bits() {
        0.
    } else {
        gain
    }
}

#[inline]
fn pcm_threshold(gain: f32) -> u32 {
    if gain == 0. {
        u32::MAX
    } else {
        (PCM_FLOOR / gain.abs().min(1.)).to_bits()
    }
}

#[inline]
fn flush_pcm(x: f32, floor: u32) -> f32 {
    if x.abs().to_bits() < floor { 0. } else { x }
}

// Ordered magnitude bits reject NaNs and infinities as well as out-of-range
// finite values. The non-short-circuit reduction lets the compiler check
// multiple samples per instruction for objects, beds and native fields.
#[inline]
fn valid_pcm(pcm: &[f32]) -> bool {
    pcm.iter().fold(true, |valid, x| {
        valid & (x.abs().to_bits() <= MAX_PCM.to_bits())
    })
}

enum MeasuredRoomState {
    Matrix(Box<dyn room::MeasuredRoom>),
    Scene(Box<brir::BrirRoom>),
}

impl MeasuredRoomState {
    #[inline(always)]
    fn reset(&mut self) {
        match self {
            Self::Matrix(r) => r.reset(),
            Self::Scene(r) => r.reset(),
        }
    }
    #[inline(always)]
    fn tail_frames(&self) -> usize {
        match self {
            Self::Matrix(r) => r.tail_frames(),
            Self::Scene(r) => r.tail_frames(),
        }
    }
}

pub struct BinauralEngine {
    config: BinauralConfig,
    slot: Arc<AtomicHeadPoseSlot>,
    timeline: PoseTimeline,
    pose: HeadPose,
    head: assets::SpatialHead,
    bus: hoa_bus::HoaBus,
    // Only an opt-in bilateral session needs a separate single-bus decoder.
    native_bus: Option<Box<hoa_bus::HoaBus>>,
    front_itd_us_per_m: f32,
    routes: routing::Routes,
    cross: crossfeed::Crossfeed,
    room: room::Room,
    measured: Option<MeasuredRoomState>,
    stereo: Vec<[f32; 2]>,
    spatial: Vec<[f32; 2]>,
    room_scratch: Vec<[f32; 2]>,
    // First used to sanitize each source, then written once by Mixer with
    // the independent LFE contribution to the finished stereo block.
    mono_scratch: Vec<f32>,
    // World-space FOA excitation in W, front, left, up order. Individual
    // first-order components survive cancellation in the omnidirectional sum.
    send: Vec<[f32; 4]>,
    brir: Vec<[f32; 2]>,
    mixer: mixer::Mixer,
    drr_plan: DrrCompPlan,
    room_plan: RoomPlan,
    drr_comp: drr_comp::DrrCompensator,
    wet_di: drr_comp::WetDirectivityFilter,
    cross_alignment: mixer::Alignment,
    brir_alignment: mixer::Alignment,
    protect: mixer::Ramp,
    meter_input: Vec<[f32; 2]>,
    metrics: BinauralMetrics,
}
impl BinauralEngine {
    pub fn new(
        config: BinauralConfig,
        slot: Arc<AtomicHeadPoseSlot>,
    ) -> Result<Self, BinauralError> {
        Self::with_room(config, slot, None)
    }
    pub fn with_room(
        config: BinauralConfig,
        slot: Arc<AtomicHeadPoseSlot>,
        measured: Option<Box<dyn room::MeasuredRoom>>,
    ) -> Result<Self, BinauralError> {
        Self::prepared(config, slot, measured.map(MeasuredRoomState::Matrix))
    }

    /// Install a prepared multichannel room while retaining scene beds and
    /// object directions through the convolver.
    pub fn with_brir(
        config: BinauralConfig,
        slot: Arc<AtomicHeadPoseSlot>,
        mut measured: brir::BrirRoom,
    ) -> Result<Self, BinauralError> {
        if measured.block_frames() != config.block_frames {
            return Err(BinauralError::InvalidConfig(
                "BRIR block size does not match the renderer".into(),
            ));
        }
        measured.reset();
        Self::prepared(
            config,
            slot,
            Some(MeasuredRoomState::Scene(Box::new(measured))),
        )
    }

    fn prepared(
        config: BinauralConfig,
        slot: Arc<AtomicHeadPoseSlot>,
        mut measured: Option<MeasuredRoomState>,
    ) -> Result<Self, BinauralError> {
        if !config.hybrid.reference && !mode2_domain_valid(&config.hybrid) {
            return Err(BinauralError::UnsupportedDomain);
        }
        if !config.valid() {
            return Err(BinauralError::InvalidConfig(
                "Invalid binaural settings".into(),
            ));
        }
        if (config.mode == BinauralMode::MeasuredControlRoomBrir || config.brir.brir_path.is_some())
            && measured.is_none()
        {
            return Err(BinauralError::BrirLoadFailed(
                "A prepared BRIR is required".into(),
            ));
        }
        let n = config.block_frames;
        let (head, bus) = assets::prepare(&config.hybrid, n)?;
        let front_itd_us_per_m = head.profile.as_ref().map_or(0., |p| {
            p.weighted_delay(p.weights(0., 0.), 0.0875) * 1e6 / (SAMPLE_RATE_HZ as f32 * 0.0875)
        });
        let (measured_gain, measured_onset, last_onset) = match &mut measured {
            Some(MeasuredRoomState::Matrix(room)) => mixer::calibrate(room.as_mut(), n)
                .ok_or_else(|| {
                    BinauralError::BrirLoadFailed(
                        "Silent, non-finite or excessive measured room response".into(),
                    )
                })?,
            Some(MeasuredRoomState::Scene(room)) => {
                let (gain, onset) = room.calibration();
                (gain, onset, room.last_onset())
            }
            None => (1., 0, 0),
        };
        // One pad for the whole room preserves every interaural and
        // inter-source delay. A cold switch must also cover the last column.
        let pad = direct_path::REFERENCE_DELAY.saturating_sub(measured_onset);
        let warmup = last_onset.max(measured_onset) + pad;
        let mixer = mixer::Mixer::new(&config, measured_gain, warmup, head.reference_gain);
        let drr_plan = drr_comp::prepare_drr_comp(&config.hybrid);
        let room_plan = room::prepare_room(&config.hybrid);
        let drr_comp = drr_comp::DrrCompensator::new_precomputed(drr_plan, mixer.active()[1]);
        let wet_di = drr_comp::WetDirectivityFilter::new_precomputed(drr_plan, mixer.active()[1]);
        let routes = routing::Routes::new(n, head.glider.as_deref());
        Ok(Self {
            head,
            bus,
            native_bus: None,
            front_itd_us_per_m,
            mixer,
            cross_alignment: mixer::Alignment::new(0),
            brir_alignment: mixer::Alignment::new(measured_onset),
            protect: mixer::Ramp::new(config.hybrid.drr_front_protect_db),
            meter_input: vec![[0.; 2]; n],
            slot,
            timeline: PoseTimeline::default(),
            pose: HeadPose::default(),
            routes,
            room: room::Room::new_precomputed(&config.hybrid, room_plan),
            measured,
            config,
            cross: Default::default(),
            stereo: vec![[0.; 2]; n],
            spatial: vec![[0.; 2]; n],
            room_scratch: vec![[0.; 2]; n],
            mono_scratch: vec![0.; n],
            send: vec![[0.; 4]; n],
            brir: vec![[0.; 2]; n],
            metrics: Default::default(),
            drr_plan,
            room_plan,
            drr_comp,
            wet_di,
        })
    }
    pub fn reset(&mut self) {
        self.routes.reset();
        self.bus.reset();
        if let Some(native) = &mut self.native_bus {
            native.reset();
        }
        self.room.reset();
        self.drr_comp.reset_state();
        self.wet_di.reset_state();
        self.cross = Default::default();
        if let Some(r) = &mut self.measured {
            r.reset();
        }
        self.timeline.reset();
        self.meter_input.fill([0.; 2]);
        self.mono_scratch.fill(0.);
        self.pose = Default::default();
        self.mixer.reset(&self.config);
        self.cross_alignment.reset();
        self.brir_alignment.reset();
        self.protect = mixer::Ramp::new(self.config.hybrid.drr_front_protect_db);
        self.metrics = Default::default();
    }

    pub fn measured_compensation(&self) -> Option<BrirCompensation> {
        self.measured.as_ref().map(|state| match state {
            MeasuredRoomState::Matrix(_) => BrirCompensation::Unknown,
            MeasuredRoomState::Scene(room) => room.compensation(),
        })
    }

    pub fn hptf_active_gain_range(&self) -> [f32; 2] {
        self.hptf_active_gain_range_for_policy(0)
    }

    pub fn hptf_active_gain_range_for_policy(&self, policy: u32) -> [f32; 2] {
        let complement = || {
            self.mixer
                .last_mode3_weight()
                .map(|weight| (1. - weight * weight).clamp(0., 1.))
        };
        match policy {
            1 => complement(),
            2 => [1., 1.],
            _ => match self.measured_compensation() {
                None | Some(BrirCompensation::Uncompensated(_)) => [1., 1.],
                Some(BrirCompensation::BakedIn | BrirCompensation::Unknown) => complement(),
            },
        }
    }

    /// Pin the direct-object K ramp while this engine is rendered as one side
    /// of a dual-engine profile transition. The next ordinary block resumes
    /// the frame-scaled ramp toward the requested configuration value.
    pub fn freeze_direct_budget(&mut self) {
        self.routes.freeze_direct_budget();
    }

    /// Apply scalar settings only. Omitted file paths mean keep the prepared
    /// assets. A different asset requires a new control-thread preparation.
    pub fn update(&mut self, c: &BinauralConfig) -> bool {
        // Reject malformed candidates before evaluating control-side plans.
        // Besides avoiding needless work, this keeps invalid geometry from
        // reaching room flight-time arithmetic with infinities or NaNs.
        if !self.can_update(c) {
            return false;
        }
        self.update_scalars_with_plans(
            c,
            drr_comp::prepare_drr_comp(&c.hybrid),
            room::prepare_room(&c.hybrid),
        )
    }

    /// Apply a scalar update using a control-thread DRR plan.  This is the
    /// render-safe entry point.  The plan is a fixed-size Copy value, so no
    /// room model, trigonometric function, or pink-grid integration runs here.
    pub fn update_precomputed(
        &mut self,
        c: &BinauralConfig,
        plan: DrrCompPlan,
        room_plan: RoomPlan,
    ) -> bool {
        if !self.can_update(c) {
            return false;
        }
        self.update_scalars_with_plans(c, plan, room_plan)
    }

    fn can_update_paths(&self, c: &BinauralConfig) -> bool {
        (c.hybrid.sofa_path.is_none() || c.hybrid.sofa_path == self.config.hybrid.sofa_path)
            && (c.brir.brir_path.is_none() || c.brir.brir_path == self.config.brir.brir_path)
    }

    fn can_update_scalars(&self, c: &BinauralConfig) -> bool {
        (c.hybrid.reference || mode2_domain_valid(&c.hybrid))
            && c.valid()
            && self.room.accepts(&c.hybrid)
            && c.block_frames == self.config.block_frames
            && c.hybrid.decoder == self.config.hybrid.decoder
            && c.hybrid.reference == self.config.hybrid.reference
            && (c.mode != BinauralMode::MeasuredControlRoomBrir || self.measured.is_some())
            && (c.brir.decay_trim_s.is_none()
                || c.brir.decay_trim_s == self.config.brir.decay_trim_s)
    }

    fn can_update(&self, c: &BinauralConfig) -> bool {
        self.can_update_paths(c) && self.can_update_scalars(c)
    }

    /// Update only the Mode 2 DRR/tilt voicing bank on a fading engine without
    /// altering its mode, mixer ramps, warmup state, or room geometry.
    pub fn update_drr_only(&mut self, h: &HybridSpatialConfig, drr_plan: DrrCompPlan) -> bool {
        if !h.drr_fr_comp.is_finite()
            || !(0.0..=1.).contains(&h.drr_fr_comp)
            || !h.preference_tilt_db_per_oct.is_finite()
            || !(-1.2..=0.6).contains(&h.preference_tilt_db_per_oct)
            || self.config.hybrid.room_dims_m != h.room_dims_m
            || self.config.hybrid.rt60_mid_s != h.rt60_mid_s
            || self.config.hybrid.externalization != h.externalization
            || self.config.hybrid.drr_front_protect_db != h.drr_front_protect_db
        {
            return false;
        }
        let changed = self.config.hybrid.drr_fr_comp != h.drr_fr_comp
            || self.config.hybrid.preference_tilt_db_per_oct != h.preference_tilt_db_per_oct;
        self.config.hybrid.drr_fr_comp = h.drr_fr_comp;
        self.config.hybrid.preference_tilt_db_per_oct = h.preference_tilt_db_per_oct;
        if changed {
            let spatial_active = self.mixer.active()[1];
            self.drr_comp
                .configure_precomputed(drr_plan, spatial_active);
            self.wet_di.configure_precomputed(drr_plan, spatial_active);
        }
        self.drr_plan = drr_plan;
        true
    }

    // The owner checked either the supplied names or the prepared assets.
    pub(crate) fn update_scalars_with_plans(
        &mut self,
        c: &BinauralConfig,
        drr_plan: DrrCompPlan,
        room_plan: RoomPlan,
    ) -> bool {
        // Keep this explicit even though `valid` also checks the domain. It
        // prevents a future generalisation of the scalar validator from
        // silently clamping a room update into the supported range.
        if !self.can_update_scalars(c) {
            return false;
        }
        let previously_active = self.mixer.active();
        let drr_controls_changed = c.hybrid.drr_fr_comp != self.config.hybrid.drr_fr_comp
            || c.hybrid.preference_tilt_db_per_oct != self.config.hybrid.preference_tilt_db_per_oct
            || c.hybrid.room_dims_m != self.config.hybrid.room_dims_m
            || c.hybrid.rt60_mid_s != self.config.hybrid.rt60_mid_s
            || c.hybrid.externalization != self.config.hybrid.externalization
            || c.hybrid.drr_front_protect_db != self.config.hybrid.drr_front_protect_db;
        self.mixer.update(c);
        // Cancelling a long room warmup can disable the convolver before
        // its first nonzero weight. Clear it even without a completed fade.
        self.retire_inactive(previously_active);
        self.protect.set(c.hybrid.drr_front_protect_db);
        self.config.mode = c.mode;
        self.config.equal_loudness_match = c.equal_loudness_match;
        self.config.crossfeed = c.crossfeed.clone();
        self.config.brir.lfe_gain_db = c.brir.lfe_gain_db;
        let h = &mut self.config.hybrid;
        h.max_direct_objects = c.hybrid.max_direct_objects;
        h.hoa_order = c.hybrid.hoa_order;
        h.head_radius_m = c.hybrid.head_radius_m;
        self.room.set_radius(h.head_radius_m);
        h.near_field_dvf = c.hybrid.near_field_dvf;
        h.lfe_gain_db = c.hybrid.lfe_gain_db;
        h.drr_front_protect_db = c.hybrid.drr_front_protect_db;
        h.drr_fr_comp = c.hybrid.drr_fr_comp;
        h.preference_tilt_db_per_oct = c.hybrid.preference_tilt_db_per_oct;
        if h.room_dims_m != c.hybrid.room_dims_m
            || h.rt60_mid_s != c.hybrid.rt60_mid_s
            || h.externalization != c.hybrid.externalization
        {
            h.externalization = c.hybrid.externalization;
            h.room_dims_m = c.hybrid.room_dims_m;
            h.rt60_mid_s = c.hybrid.rt60_mid_s;
            self.room.configure_precomputed(h, room_plan);
        }
        let active = self.mixer.active();
        if drr_controls_changed || active[1] != previously_active[1] {
            self.drr_comp.configure_precomputed(drr_plan, active[1]);
            self.wet_di.configure_precomputed(drr_plan, active[1]);
        }
        self.drr_plan = drr_plan;
        self.room_plan = room_plan;
        true
    }

    pub fn tail_frames(&self) -> usize {
        let [cross, spatial, measured] = self.mixer.active();
        let mut tail = if cross {
            self.cross_alignment
                .tail(self.cross.tail(&self.config.crossfeed))
        } else {
            0
        };
        if spatial {
            tail = tail
                .max(self.routes.tail_frames())
                .max(self.bus.tail_frames())
                .max(self.room.tail());
            if let Some(native) = &self.native_bus {
                tail = tail.max(native.tail_frames());
            }
            tail = tail
                .max(self.drr_comp.tail_frames())
                .max(self.wet_di.tail_frames());
        }
        if measured && let Some(r) = &self.measured {
            tail = tail.max(self.brir_alignment.tail(r.tail_frames()));
        }
        tail
    }

    pub fn metrics(&self) -> BinauralMetrics {
        self.metrics
    }

    /// Return the last control-thread prepared DRR bank for lock-free handoff
    /// when a concurrent Snapshot read has to retry.
    pub fn drr_plan(&self) -> DrrCompPlan {
        self.drr_plan
    }

    pub fn room_plan(&self) -> RoomPlan {
        self.room_plan
    }

    /// Last mixed stereo block, including mode trim and crossfade, immediately
    /// before the isolated LFE is added. A resource fade can blend this signal
    /// independently of the common LFE. Rejected inputs leave both views at
    /// the preceding valid block. Reset clears them to silence.
    #[inline]
    pub fn programme(&self) -> &[[f32; 2]] {
        &self.meter_input
    }

    /// Single discrete LFE contribution to both output ears, including the
    /// current mode gain. The mixer saves it before stereo addition so a
    /// resource transition can retain bass below the programme's rounding
    /// threshold without recovering it by subtracting two loud signals.
    #[inline]
    pub fn bass(&self) -> &[f32] {
        &self.mono_scratch
    }

    /// Source frames to run a replacement engine before its resource fade.
    /// Preserve measured-room predelay when it exceeds the 1 ms origin.
    pub fn warmup_frames(&self) -> usize {
        self.mixer.warmup_frames()
    }

    /// Timestamp outside the DSP core to keep rendering free of clock I/O.
    pub fn metrics_at(&self, now_qpc_ns: u64) -> BinauralMetrics {
        let mut m = self.metrics;
        let ts = self.pose_timestamp_ns();
        if ts != 0 {
            m.head_pose_age_us = now_qpc_ns.saturating_sub(ts) / 1000;
        }
        m
    }

    /// QPC timestamp actually consumed for the last valid render. Reading
    /// the shared slot again here would risk reporting a newer pose.
    pub fn pose_timestamp_ns(&self) -> u64 {
        if self.pose.flags & 1 == 0 {
            0
        } else {
            self.pose.timestamp_ns
        }
    }

    /// Timing of the tracker sample actually used by the most recent render.
    /// This never polls the producer a second time.
    pub fn pose_status(&self) -> PoseStatus {
        self.timeline.status()
    }

    pub fn is_direct_object(&self, slot_id: u32, generation: u64) -> bool {
        self.routes.direct(slot_id, generation)
    }

    fn route(
        &mut self,
        (id, generation): (u32, u64),
        position: [f64; 3],
        pcm: &[f32],
        gain: f32,
        bed: Option<BedChannel>,
        [stereo, spatial, wet]: [bool; 3],
    ) {
        if !stereo && !spatial {
            return;
        }
        let gain = audible_gain(gain);
        let floor = pcm_threshold(gain);
        for (dst, &x) in self.mono_scratch.iter_mut().zip(pcm) {
            *dst = SPATIAL_SCALE * flush_pcm(x, floor);
        }
        let pcm = &self.mono_scratch;
        let angles = spherical(position);
        let [world_az, world_el, _] = angles;
        if stereo {
            let pan = match bed {
                Some(BedChannel::FrontLeft) => 1.,
                Some(BedChannel::FrontRight) => -1.,
                _ => (world_az.sin() * world_el.cos()) as f32,
            };
            let gl = gain * ((1. + pan) * 0.5).sqrt();
            let gr = gain * ((1. - pan) * 0.5).sqrt();
            for (x, s) in pcm.iter().zip(&mut self.stereo) {
                let x = x * (1. / SPATIAL_SCALE);
                s[0] += gl * x;
                s[1] += gr * x;
            }
        }
        if !spatial {
            return;
        }
        let world = if bed.is_some() {
            position
        } else {
            self.pose.translated(position)
        };
        let h = &self.config.hybrid;
        if wet {
            // Protect dialogue in world coordinates. Turning the head must
            // not change how much energy excites the room.
            let coeff = -0.05 * ((world_az.cos() * world_el.cos()) as f32).max(0.).powi(4);
            let start = coeff * self.protect.value(0);
            let end = coeff * self.protect.value(pcm.len());
            let first = gain * 10f32.powf(start);
            let last = if end == start {
                first
            } else {
                gain * 10f32.powf(end)
            };
            let step = (last - first) / pcm.len() as f32;
            // Preserve each source's direction, slot and generation for the
            // early reflections. Feed the diffuse field in world coordinates.
            let early_direct = bed.is_some() || self.routes.direct(id, generation);
            if early_direct {
                self.room.reflect(
                    (id, generation),
                    position,
                    bed,
                    pcm,
                    [first, step],
                    &self.pose,
                );
            }
            let [x, y, z] = position;
            let radius = angles[2];
            let basis = if radius == 0. {
                [1., 1., 0., 0.]
            } else {
                [
                    1.,
                    (-z / radius) as f32,
                    (-x / radius) as f32,
                    (y / radius) as f32,
                ]
            };
            // Mode 2's image-source reflector is the canonical early return.
            // Do not enqueue a delayed direct copy in the isolated decoder.
            // Overflow objects continue through the diffuse FOA send below
            // and never consume private early state.
            if step == 0. {
                let weights = basis.map(|v| v * first);
                for (x, send) in pcm.iter().zip(&mut self.send) {
                    for j in 0..4 {
                        send[j] += weights[j] * x;
                    }
                }
            } else {
                for (i, (x, send)) in pcm.iter().zip(&mut self.send).enumerate() {
                    let pressure = (first + step * (i + 1) as u32 as f32) * x;
                    for j in 0..4 {
                        send[j] += basis[j] * pressure;
                    }
                }
            }
        }
        self.routes.render(
            routing::SpatialInput {
                id,
                pcm,
                gain,
                world,
                pose: &self.pose,
                head: &self.head,
                config: h,
            },
            (world.map(f64::to_bits) == position.map(f64::to_bits)).then_some(angles),
            &mut self.bus,
            &mut self.spatial,
        );
    }

    fn validate<'a>(
        &mut self,
        scene: &SceneFrame<'a>,
        l: &[f32],
        r: &[f32],
    ) -> Result<Option<&'a [f32]>, BinauralError> {
        let n = self.config.block_frames;
        let length = |got| {
            if got == n {
                Ok(())
            } else {
                Err(BinauralError::InvalidFrameLength { expected: n, got })
            }
        };
        length(scene.frames)?;
        length(l.len())?;
        length(r.len())?;
        if scene.objects.len() > MAX_SCENE_OBJECTS || scene.beds.len() > MAX_BED_CHANNELS {
            return Err(BinauralError::InvalidScene);
        }
        let check = |pcm: &[f32]| {
            length(pcm.len())?;
            if !valid_pcm(pcm) {
                return Err(BinauralError::NonFiniteInput);
            }
            Ok(())
        };
        self.routes.begin();
        let mut lfe = scene.lfe;
        if let Some(x) = lfe {
            check(x)?;
        }
        for b in scene.beds {
            check(b.pcm)?;
            if b.channel == BedChannel::LowFrequency {
                if lfe.replace(b.pcm).is_some() {
                    return Err(BinauralError::InvalidScene);
                }
            } else {
                self.routes.register(routing::bed_id(b.channel), 0)?;
            }
        }
        for o in scene.objects {
            check(o.pcm)?;
            if !o.gain.is_finite()
                || o.gain.abs() > MAX_GAIN
                || !o.raw_xyz_m.iter().all(|x| x.abs() <= pose::MAX_COORD_M)
            {
                return Err(BinauralError::NonFiniteInput);
            }
            if o.slot_id >= 1 << 31 {
                return Err(BinauralError::InvalidScene);
            }
            self.routes.register(o.slot_id, o.generation)?;
        }
        Ok(lfe)
    }

    // Keep both product entry points visible to the x64 render-stack audit.
    #[inline(never)]
    pub fn process_block(
        &mut self,
        scene: &SceneFrame<'_>,
        l: &mut [f32],
        r: &mut [f32],
    ) -> Result<(), BinauralError> {
        self.render_scene_at(scene, &[], l, r, 0, 0)
    }

    /// Render one fixed-size block using the current QPC time and the expected
    /// nanoseconds until playout. A tracking host prepares a 120-frame engine
    /// and calls this four times per 480-frame packet, sampling the real clock
    /// on each call. Only the first sub-block inherits a packet discontinuity.
    /// Use [`Self::process_block`] for untimed input.
    #[inline(never)]
    pub fn process_block_timed(
        &mut self,
        scene: &SceneFrame<'_>,
        l: &mut [f32],
        r: &mut [f32],
        now_qpc_ns: u64,
        lookahead_ns: u64,
    ) -> Result<(), BinauralError> {
        self.render_scene_at(scene, &[], l, r, now_qpc_ns, lookahead_ns)
    }

    fn render_scene(
        &mut self,
        scene: &SceneFrame<'_>,
        hoa_scenes: &[HoaSceneSlice<'_>],
        l: &mut [f32],
        r: &mut [f32],
    ) -> Result<(), BinauralError> {
        self.render_scene_at(scene, hoa_scenes, l, r, 0, 0)
    }

    #[inline(never)]
    fn render_scene_at(
        &mut self,
        scene: &SceneFrame<'_>,
        hoa_scenes: &[HoaSceneSlice<'_>],
        l: &mut [f32],
        r: &mut [f32],
        now_qpc_ns: u64,
        lookahead_ns: u64,
    ) -> Result<(), BinauralError> {
        let lfe = self.validate(scene, l, r)?;
        if scene.discontinuity {
            self.reset();
        }
        self.pose = self
            .timeline
            .sample(&self.slot, now_qpc_ns, lookahead_ns, scene.frames);
        let active = self.mixer.active();
        let stereo_active =
            active[0] || (active[2] && matches!(self.measured, Some(MeasuredRoomState::Matrix(_))));
        // Continue feeding a fading room until its last audible sample.
        // Skip the per-source send entirely in a settled dry session.
        let wet = active[1] && self.room.rendering();
        let route_active = [stereo_active, active[1], wet];
        if stereo_active {
            self.stereo.fill([0.; 2]);
        }
        let direct = if active[1] {
            // Advance K-step throttling only while the spatial route bank is
            // active; once crossfeed or BRIR retires the bank (`routes.reset`),
            // reactivation starts cleanly from the new target without a stale
            // ramp accumulated while inactive.
            let direct_limit = self
                .routes
                .effective_direct_budget(self.config.hybrid.max_direct_objects, scene.frames);
            self.spatial.fill([0.; 2]);
            if wet {
                self.send.fill([0.; 4]);
            }
            self.bus.begin(
                self.config.hybrid.hoa_order,
                self.config.hybrid.head_radius_m,
                &self.pose,
            );
            self.routes.commit(
                scene,
                direct_limit,
                &self.pose,
                &mut self.bus,
                &mut self.spatial,
            )
        } else {
            0
        };
        for o in scene.objects {
            self.route(
                (o.slot_id, o.generation),
                o.raw_xyz_m,
                o.pcm,
                o.gain,
                None,
                route_active,
            );
        }
        let mut beds = 0;
        for b in scene.beds {
            if b.channel != BedChannel::LowFrequency {
                beds += 1;
                self.route(
                    (routing::bed_id(b.channel), 0),
                    b.channel.direction(),
                    b.pcm,
                    1.,
                    Some(b.channel),
                    route_active,
                );
            }
        }
        if active[1] {
            if let Some(native) = &mut self.native_bus {
                // Keep pose, order/radius fades and tails on the same clock,
                // including blocks sent through the original API.
                native.begin(
                    self.config.hybrid.hoa_order,
                    self.config.hybrid.head_radius_m,
                    &self.pose,
                );
                native.add_native(hoa_scenes);
                native.finish_add(&mut self.spatial);
            } else {
                self.bus.add_native(hoa_scenes);
            }
            self.bus.finish_add(&mut self.spatial);
            for x in self.spatial.iter_mut().flatten() {
                *x = flush_pcm(*x, (PCM_FLOOR * SPATIAL_SCALE).to_bits()) * (1. / SPATIAL_SCALE);
            }
            if wet {
                for x in self.send.iter_mut().flatten() {
                    *x =
                        flush_pcm(*x, (PCM_FLOOR * SPATIAL_SCALE).to_bits()) * (1. / SPATIAL_SCALE);
                }
                if self.wet_di.is_bypassed() {
                    self.room.add(&self.send, &mut self.spatial, &self.pose);
                } else {
                    self.room_scratch.fill([0.; 2]);
                    self.room
                        .add(&self.send, &mut self.room_scratch, &self.pose);
                    self.wet_di.process(&mut self.room_scratch);
                    for (spatial, wet) in self.spatial.iter_mut().zip(&self.room_scratch) {
                        spatial[0] += wet[0];
                        spatial[1] += wet[1];
                    }
                }
            }
            self.drr_comp.process(&mut self.spatial);
        }
        self.protect.advance(scene.frames);
        if active[2]
            && let Some(brir) = &mut self.measured
        {
            let valid = match brir {
                MeasuredRoomState::Matrix(room) => {
                    self.brir.copy_from_slice(&self.stereo);
                    room.process(&mut self.brir);
                    true
                }
                MeasuredRoomState::Scene(room) => {
                    room.process_validated_scene(scene, &self.pose, &mut self.brir)
                }
            };
            // A custom room can violate the linear impulse response measured
            // at preparation. Keep failures out of the alignment history and
            // mark the discontinuity before accepting another scene.
            if !valid
                || self
                    .brir
                    .iter()
                    .flatten()
                    .any(|x| !x.is_finite() || x.abs() > mixer::ROOM_OUTPUT_LIMIT)
            {
                self.reset();
                l.fill(0.);
                r.fill(0.);
                return Err(BinauralError::InvalidRoomResponse);
            }
            self.brir_alignment.process(&mut self.brir);
        }
        if active[0] {
            self.cross.process(&mut self.stereo, &self.config.crossfeed);
            self.cross_alignment.process(&mut self.stereo);
        }
        self.mixer.mix(
            [&self.stereo, &self.spatial, &self.brir],
            &mut self.meter_input,
            lfe,
            &mut self.mono_scratch,
            l,
            r,
        );
        let (ild, ic) = metrics::correlation(&self.meter_input);
        self.metrics = BinauralMetrics {
            active_direct_objects: direct as u32,
            overflow_hoa_objects: if active[1] {
                (scene.objects.len() - direct) as u32
            } else {
                0
            },
            active_bed_channels: beds,
            measured_itd_us_front: if active[1] {
                self.front_itd_us_per_m * self.config.hybrid.head_radius_m
            } else {
                0.
            },
            measured_ild_db: ild,
            measured_ic: ic,
            mode_xfade_active: self.mixer.fading(),
            ..Default::default()
        };
        self.retire_inactive(active);
        Ok(())
    }

    // A stopped engine must not replay old filter memory on reactivation.
    fn retire_inactive(&mut self, active: [bool; 3]) {
        let remaining = self.mixer.active();
        if active[0] && !remaining[0] {
            self.cross = Default::default();
            self.cross_alignment.reset();
        }
        if active[1] && !remaining[1] {
            self.room.reset();
            self.drr_comp.reset_state();
            self.wet_di.reset_state();
            self.routes.reset();
            self.bus.reset();
            if let Some(native) = &mut self.native_bus {
                native.reset();
            }
        }
        if active[2]
            && !remaining[2]
            && let Some(brir) = &mut self.measured
        {
            brir.reset();
            self.brir_alignment.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_cache_reuses_unchanged_lookups_and_invalidates_on_changes() {
        let sofa_path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/phase0.sofa");
        let mut cfg = BinauralConfig {
            block_frames: 64,
            ..Default::default()
        };
        cfg.hybrid.externalization = 0.;
        cfg.hybrid.sofa_path = Some(sofa_path.into());
        let slot = Arc::new(AtomicHeadPoseSlot::default());
        let mut engine = BinauralEngine::new(cfg.clone(), Arc::clone(&slot)).unwrap();
        let pcm = [0.25_f32; 64];
        let mut l = [0.0_f32; 64];
        let mut r = [0.0_f32; 64];

        let run_one = |engine: &mut BinauralEngine, pos: [f64; 3], l: &mut [f32], r: &mut [f32]| {
            let objects = [ObjectSlice {
                slot_id: 1,
                generation: 1,
                raw_xyz_m: pos,
                gain: 1.,
                pcm: &pcm,
            }];
            let scene = SceneFrame {
                seq: 0,
                frames: 64,
                objects: &objects,
                beds: &[],
                lfe: None,
                discontinuity: false,
            };
            engine.process_block(&scene, l, r).unwrap();
        };

        // Block 1: cold miss.
        run_one(&mut engine, [0., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice_cache_hits(1), Some(0));
        assert!(engine.is_direct_object(1, 1));

        // Block 2: identical (az, el, head_radius_m, profile_id) -> cache hit.
        run_one(&mut engine, [0., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice_cache_hits(1), Some(1));

        // Allow FIR + delay history to reach steady state, then verify bit-identical output.
        for _ in 0..8 {
            run_one(&mut engine, [0., 1., 0.], &mut l, &mut r);
        }
        let hits_before = engine.routes.voice_cache_hits(1).unwrap();
        let steady_l = l;
        let steady_r = r;
        run_one(&mut engine, [0., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice_cache_hits(1), Some(hits_before + 1));
        assert_eq!(l, steady_l);
        assert_eq!(r, steady_r);

        // Direction change with ITD shift: miss on moving block (retimed), miss on
        // settle block (ramps from retimed to unmodified), then hit on next static block.
        let hits_after_steady = engine.routes.voice_cache_hits(1).unwrap();
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice_cache_hits(1), Some(hits_after_steady));
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice_cache_hits(1), Some(hits_after_steady));
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(
            engine.routes.voice_cache_hits(1),
            Some(hits_after_steady + 1)
        );

        // head_radius_m change -> cache miss, then settle -> cache hit.
        let hits_before_radius = engine.routes.voice_cache_hits(1).unwrap();
        cfg.hybrid.head_radius_m = 0.095;
        assert!(engine.update(&cfg));
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice_cache_hits(1), Some(hits_before_radius));
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice_cache_hits(1), Some(hits_before_radius));
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(
            engine.routes.voice_cache_hits(1),
            Some(hits_before_radius + 1)
        );

        // Replacing the SOFA Profile instance at the same direction and head radius
        // must invalidate the cache (keep original_profile alive to avoid address reuse).
        let original_profile = engine.head.profile.clone();
        let replacement_profile = Arc::new(sofa::Profile::load(sofa_path).unwrap());
        let hits_before_swap = engine.routes.voice_cache_hits(1).unwrap();
        engine.head.profile = Some(replacement_profile);
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice_cache_hits(1), Some(hits_before_swap));
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(
            engine.routes.voice_cache_hits(1),
            Some(hits_before_swap + 1)
        );

        // Switching from SOFA to synthetic (None) must also invalidate the cache.
        let hits_before_synthetic = engine.routes.voice_cache_hits(1).unwrap();
        engine.head.profile = None;
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(
            engine.routes.voice_cache_hits(1),
            Some(hits_before_synthetic)
        );
        drop(original_profile);

        // reset() clears voice pool and invalidates cache.
        engine.reset();
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice_cache_hits(1), Some(0));
    }
}
