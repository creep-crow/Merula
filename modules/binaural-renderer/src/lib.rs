#![forbid(unsafe_code)]
use std::sync::Arc;
mod assets;
pub mod brir;
mod calibration;
mod correction;
pub mod crossfeed;
#[cfg(test)]
#[path = "../tests/support/diffuse_power.rs"]
mod diffuse_power;
pub mod direct_path;
mod dtf;
mod dvf;
mod glide;
pub mod hoa_bus;
mod hoa_fir;
mod hoa_input;
pub mod hptf;
pub mod hrtf;
mod mesh;
pub mod metrics;
mod mixer;
pub mod pose;
pub mod profile_file;
pub mod room;
mod rotation;
mod routing;
pub mod scene;
mod shared_correction;
pub mod sofa;
mod solver;
pub mod upsample;
pub use pose::*;
pub use scene::*;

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
    InvalidFrameLength { expected: usize, got: usize },
    NonFiniteInput,
    InvalidRoomResponse,
    InvalidScene,
    SofaLoadFailed(String),
    BrirLoadFailed(String),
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
            && (0.1..=0.8).contains(&h.rt60_mid_s)
            && h.room_dims_m.iter().all(|x| (1.0..=30.).contains(x))
            && (0.0..=24.).contains(&h.drr_front_protect_db)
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

/// Control-thread prepared Mode 3 room ready for zero-allocation audio-thread swap.
pub struct PreparedRoom {
    room: Box<dyn room::MeasuredRoom>,
    gain: f32,
    onset: usize,
    alignment: mixer::Alignment,
    path: Option<String>,
    decay_trim_s: Option<f32>,
}

/// Retired Mode 3 room buffers returned by the audio thread for control-thread deallocation.
pub struct RetiredRoom {
    _room: Option<Box<dyn room::MeasuredRoom>>,
    _alignment: mixer::Alignment,
    _path: Option<String>,
}

/// Control-thread prepared HRTF/HOA head assets ready for zero-allocation audio-thread swap.
pub struct PreparedHead {
    head: assets::SpatialHead,
    bus: hoa_bus::HoaBus,
    routes: routing::Routes,
    front_itd_us_per_m: f32,
    sofa_path: Option<String>,
}

/// Retired HRTF/HOA head assets returned by the audio thread for control-thread deallocation.
pub struct RetiredHead {
    _head: Option<assets::SpatialHead>,
    _bus: Option<hoa_bus::HoaBus>,
    _routes: Option<routing::Routes>,
    _native_bus: Option<Box<hoa_bus::HoaBus>>,
    _sofa_path: Option<String>,
}

pub struct BinauralEngine {
    config: BinauralConfig,
    slot: Arc<AtomicHeadPoseSlot>,
    pose: HeadPose,
    head: assets::SpatialHead,
    bus: hoa_bus::HoaBus,
    // Only an opt-in bilateral session needs a separate single-bus decoder.
    native_bus: Option<Box<hoa_bus::HoaBus>>,
    front_itd_us_per_m: f32,
    routes: routing::Routes,
    cross: crossfeed::Crossfeed,
    room: room::Room,
    measured: Option<Box<dyn room::MeasuredRoom>>,
    outgoing_measured: Option<Box<dyn room::MeasuredRoom>>,
    outgoing_brir_alignment: mixer::Alignment,
    outgoing_brir_buf: Vec<[f32; 2]>,
    brir_swap_fade: usize,
    retired_room: Option<RetiredRoom>,
    outgoing_head: Option<RetiredHead>,
    head_swap_fade: usize,
    retired_head: Option<RetiredHead>,
    room_bus: Vec<f32>,
    room_bed_dirs: [[f64; 3]; brir::ROOM_CHANNELS],
    stereo: Vec<[f32; 2]>,
    spatial: Vec<[f32; 2]>,
    clean: Vec<f32>,
    send: Vec<f32>,
    brir: Vec<[f32; 2]>,
    mixer: mixer::Mixer,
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

    /// Control thread only: load, condition, normalize, plan, and calibrate a Mode 3 room
    /// from `BrirConfig` (Impulcifer multichannel WAV or 4D SOFA).
    pub fn prepare_room(
        cfg: &BrirConfig,
        block_frames: usize,
    ) -> Result<PreparedRoom, BinauralError> {
        let Some(path) = cfg.brir_path.as_deref() else {
            return Err(BinauralError::BrirLoadFailed(
                "A prepared BRIR path is required".into(),
            ));
        };
        if cfg.decay_trim_s.is_some_and(|t| !t.is_finite() || t < 0.) {
            return Err(BinauralError::InvalidConfig(
                "Invalid BRIR decay_trim_s".into(),
            ));
        }
        let room = Box::new(brir::NupolsRoom::load(path, cfg.decay_trim_s)?)
            as Box<dyn room::MeasuredRoom>;
        Self::prepare_room_from_measured(
            room,
            block_frames,
            cfg.brir_path.clone(),
            cfg.decay_trim_s,
        )
    }

    /// Control thread only: calibrate any `MeasuredRoom` into a `PreparedRoom` for live swap.
    pub fn prepare_room_from_measured(
        mut room: Box<dyn room::MeasuredRoom>,
        block_frames: usize,
        path: Option<String>,
        decay_trim_s: Option<f32>,
    ) -> Result<PreparedRoom, BinauralError> {
        let (gain, onset) = mixer::calibrate(room.as_mut(), block_frames).ok_or_else(|| {
            BinauralError::BrirLoadFailed(
                "Silent, non-finite or excessive measured room response".into(),
            )
        })?;
        Ok(PreparedRoom {
            room,
            gain,
            onset,
            alignment: mixer::Alignment::new(onset),
            path,
            decay_trim_s,
        })
    }

    /// Control thread only: prepare a new SOFA HRTF/HOA head asset for live hot-reload.
    pub fn prepare_head(
        cfg: &HybridSpatialConfig,
        block_frames: usize,
    ) -> Result<PreparedHead, BinauralError> {
        let (head, bus) = assets::prepare(cfg, block_frames)?;
        let front_itd_us_per_m = head.profile.as_ref().map_or(0., |p| {
            p.weighted_delay(p.weights(0., 0.), 0.0875) * 1e6 / (SAMPLE_RATE_HZ as f32 * 0.0875)
        });
        let routes = routing::Routes::new(block_frames, head.glider.as_deref());
        Ok(PreparedHead {
            head,
            bus,
            routes,
            front_itd_us_per_m,
            sofa_path: cfg.sofa_path.clone(),
        })
    }

    /// Audio thread safe: swap in a control-thread `PreparedRoom` with zero allocations and
    /// zero deallocations. Initiates a 20 ms equal-power crossfade when Mode 3 is active.
    /// Any previously retired room is returned for control-thread deallocation.
    pub fn swap_room(&mut self, mut next: PreparedRoom) -> Option<RetiredRoom> {
        let mut evicted = self.retired_room.take();
        let active = self.mixer.active();
        if active[2] && self.measured.is_some() {
            // Move current active room into outgoing slot for 20 ms equal-power crossfade.
            let old_out = self
                .outgoing_measured
                .replace(self.measured.take().unwrap());
            let mut old_align = mixer::Alignment::empty();
            std::mem::swap(&mut old_align, &mut self.outgoing_brir_alignment);
            std::mem::swap(&mut self.outgoing_brir_alignment, &mut self.brir_alignment);
            self.brir_alignment = next.alignment;
            self.measured = Some(next.room);
            self.brir_swap_fade = mixer::FADE;
            let old_path = std::mem::replace(&mut self.config.brir.brir_path, next.path);
            self.config.brir.decay_trim_s = next.decay_trim_s;
            self.mixer
                .set_measured_calibration(next.gain, next.onset, &self.config);
            if old_out.is_some() || old_path.is_some() {
                if evicted.is_none() {
                    evicted = Some(RetiredRoom {
                        _room: old_out,
                        _alignment: old_align,
                        _path: old_path,
                    });
                } else {
                    self.retired_room = Some(RetiredRoom {
                        _room: old_out,
                        _alignment: old_align,
                        _path: old_path,
                    });
                }
            }
        } else {
            next.room.reset();
            let old_room = self.measured.replace(next.room);
            let old_align = std::mem::replace(&mut self.brir_alignment, next.alignment);
            let old_path = std::mem::replace(&mut self.config.brir.brir_path, next.path);
            self.config.brir.decay_trim_s = next.decay_trim_s;
            self.brir_swap_fade = 0;
            self.mixer
                .set_measured_calibration(next.gain, next.onset, &self.config);
            if old_room.is_some() || old_path.is_some() {
                if evicted.is_none() {
                    evicted = Some(RetiredRoom {
                        _room: old_room,
                        _alignment: old_align,
                        _path: old_path,
                    });
                } else {
                    self.retired_room = Some(RetiredRoom {
                        _room: old_room,
                        _alignment: old_align,
                        _path: old_path,
                    });
                }
            }
        }
        evicted
    }

    /// Take any finished outgoing room for off-audio-thread deallocation.
    pub fn take_retired_room(&mut self) -> Option<RetiredRoom> {
        if let Some(retired) = self.retired_room.take() {
            return Some(retired);
        }
        if self.brir_swap_fade == 0 && self.outgoing_measured.is_some() {
            let finished = self.outgoing_measured.take();
            let mut old_align = mixer::Alignment::empty();
            std::mem::swap(&mut old_align, &mut self.outgoing_brir_alignment);
            return Some(RetiredRoom {
                _room: finished,
                _alignment: old_align,
                _path: None,
            });
        }
        None
    }

    /// True if a measured Mode 3 room is currently loaded.
    pub fn has_measured_room(&self) -> bool {
        self.measured.is_some()
    }

    /// Audio thread safe: swap in a control-thread `PreparedHead` (SOFA profile) with zero
    /// allocations and zero deallocations, crossfading over 20 ms equal-power when Mode 2 is active.
    pub fn swap_head(&mut self, next: PreparedHead) -> Option<RetiredHead> {
        let evicted = self.retired_head.take();
        let old_head = std::mem::replace(&mut self.head, next.head);
        let old_bus = std::mem::replace(&mut self.bus, next.bus);
        let old_routes = std::mem::replace(&mut self.routes, next.routes);
        let old_native = self.native_bus.take();
        let old_path = std::mem::replace(&mut self.config.hybrid.sofa_path, next.sofa_path);
        self.front_itd_us_per_m = next.front_itd_us_per_m;
        self.mixer
            .set_spatial_gain(self.head.reference_gain, &self.config);
        let retired = RetiredHead {
            _head: Some(old_head),
            _bus: Some(old_bus),
            _routes: Some(old_routes),
            _native_bus: old_native,
            _sofa_path: old_path,
        };
        if self.mixer.active()[1] {
            let prev_out = self.outgoing_head.replace(retired);
            self.head_swap_fade = mixer::FADE;
            evicted.or(prev_out)
        } else {
            self.head_swap_fade = 0;
            if evicted.is_none() {
                Some(retired)
            } else {
                self.retired_head = Some(retired);
                evicted
            }
        }
    }

    /// Take any finished outgoing head assets for off-audio-thread deallocation.
    pub fn take_retired_head(&mut self) -> Option<RetiredHead> {
        if let Some(retired) = self.retired_head.take() {
            return Some(retired);
        }
        if self.head_swap_fade == 0 {
            return self.outgoing_head.take();
        }
        None
    }

    fn measured_multichannel(&self) -> bool {
        self.measured
            .as_deref()
            .is_some_and(room::MeasuredRoom::supports_multichannel)
            || (self.brir_swap_fade > 0
                && self
                    .outgoing_measured
                    .as_deref()
                    .is_some_and(room::MeasuredRoom::supports_multichannel))
    }

    fn measured_needs_stereo(&self) -> bool {
        self.measured
            .as_deref()
            .is_some_and(|r| !r.supports_multichannel())
            || (self.brir_swap_fade > 0
                && self
                    .outgoing_measured
                    .as_deref()
                    .is_some_and(|r| !r.supports_multichannel()))
    }

    pub fn with_room(
        config: BinauralConfig,
        slot: Arc<AtomicHeadPoseSlot>,
        mut measured: Option<Box<dyn room::MeasuredRoom>>,
    ) -> Result<Self, BinauralError> {
        if !config.valid() {
            return Err(BinauralError::InvalidConfig(
                "Invalid binaural settings".into(),
            ));
        }
        if measured.is_none()
            && let Some(path) = config.brir.brir_path.as_deref()
        {
            measured = Some(
                Box::new(brir::NupolsRoom::load(path, config.brir.decay_trim_s)?)
                    as Box<dyn room::MeasuredRoom>,
            );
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
        let (measured_gain, measured_onset) = if let Some(room) = measured.as_deref_mut() {
            mixer::calibrate(room, n).ok_or_else(|| {
                BinauralError::BrirLoadFailed(
                    "Silent, non-finite or excessive measured room response".into(),
                )
            })?
        } else {
            (1., 0)
        };
        let mixer = mixer::Mixer::new(&config, measured_gain, measured_onset, head.reference_gain);
        let routes = routing::Routes::new(n, head.glider.as_deref());
        Ok(Self {
            head,
            bus,
            native_bus: None,
            front_itd_us_per_m,
            mixer,
            cross_alignment: mixer::Alignment::new(0),
            brir_alignment: mixer::Alignment::new(measured_onset),
            outgoing_brir_alignment: mixer::Alignment::empty(),
            outgoing_measured: None,
            outgoing_brir_buf: vec![[0.; 2]; n],
            brir_swap_fade: 0,
            retired_room: None,
            outgoing_head: None,
            head_swap_fade: 0,
            retired_head: None,
            room_bus: vec![0.; brir::ROOM_CHANNELS * n],
            room_bed_dirs: brir::room_bed_directions(),
            protect: mixer::Ramp::new(config.hybrid.drr_front_protect_db),
            meter_input: vec![[0.; 2]; n],
            slot,
            pose: HeadPose::default(),
            routes,
            room: room::Room::new(&config.hybrid),
            measured,
            config,
            cross: Default::default(),
            stereo: vec![[0.; 2]; n],
            spatial: vec![[0.; 2]; n],
            clean: vec![0.; n],
            send: vec![0.; n],
            brir: vec![[0.; 2]; n],
            metrics: Default::default(),
        })
    }
    pub fn reset(&mut self) {
        self.routes.reset();
        self.bus.reset();
        if let Some(native) = &mut self.native_bus {
            native.reset();
        }
        self.room.reset();
        self.cross = Default::default();
        if let Some(r) = &mut self.measured {
            r.reset();
        }
        if let Some(r) = &mut self.outgoing_measured {
            r.reset();
        }
        self.brir_swap_fade = 0;
        self.head_swap_fade = 0;
        self.pose = Default::default();
        self.mixer.reset(&self.config);
        self.cross_alignment.reset();
        self.brir_alignment.reset();
        self.outgoing_brir_alignment.reset();
        self.protect = mixer::Ramp::new(self.config.hybrid.drr_front_protect_db);
        self.metrics = Default::default();
    }

    /// Apply scalar settings only. Omitted file paths mean keep the prepared
    /// assets. A different asset requires a new control-thread preparation.
    pub fn update(&mut self, c: &BinauralConfig) -> bool {
        if !c.valid()
            || c.block_frames != self.config.block_frames
            || c.hybrid.decoder != self.config.hybrid.decoder
            || c.hybrid.reference != self.config.hybrid.reference
            || (c.mode == BinauralMode::MeasuredControlRoomBrir && self.measured.is_none())
            || (c.hybrid.sofa_path.is_some() && c.hybrid.sofa_path != self.config.hybrid.sofa_path)
            || (c.brir.brir_path.is_some() && c.brir.brir_path != self.config.brir.brir_path)
            || (c.brir.decay_trim_s.is_some()
                && c.brir.decay_trim_s != self.config.brir.decay_trim_s)
        {
            return false;
        }
        let previously_active = self.mixer.active();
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
        h.near_field_dvf = c.hybrid.near_field_dvf;
        h.lfe_gain_db = c.hybrid.lfe_gain_db;
        h.drr_front_protect_db = c.hybrid.drr_front_protect_db;
        if h.room_dims_m != c.hybrid.room_dims_m
            || h.rt60_mid_s != c.hybrid.rt60_mid_s
            || h.externalization != c.hybrid.externalization
        {
            h.externalization = c.hybrid.externalization;
            h.room_dims_m = c.hybrid.room_dims_m;
            h.rt60_mid_s = c.hybrid.rt60_mid_s;
            self.room.configure(h);
        }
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
        }
        if measured && let Some(r) = &self.measured {
            tail = tail.max(self.brir_alignment.tail(r.tail_frames()));
        }
        tail
    }

    pub fn metrics(&self) -> BinauralMetrics {
        self.metrics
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

    pub fn is_direct_object(&self, slot_id: u32, generation: u64) -> bool {
        self.routes.direct(slot_id, generation)
    }

    fn route(
        &mut self,
        id: u32,
        position: [f64; 3],
        pcm: &[f32],
        gain: f32,
        bed: Option<BedChannel>,
        active: [bool; 3],
    ) {
        let gain = audible_gain(gain);
        let floor = pcm_threshold(gain);
        for (dst, &x) in self.clean.iter_mut().zip(pcm) {
            *dst = SPATIAL_SCALE * flush_pcm(x, floor);
        }
        let pcm = &self.clean;
        let angles = spherical(position);
        let [world_az, world_el, _] = angles;
        let need_stereo_brir = active[2] && self.measured_needs_stereo();
        if active[0] || need_stereo_brir {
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
        if active[2] && self.measured_multichannel() {
            let n = pcm.len();
            if let Some(idx) = bed.and_then(brir::bed_to_room_index) {
                let dst = &mut self.room_bus[idx * n..(idx + 1) * n];
                for (x, d) in pcm.iter().zip(dst) {
                    *d += gain * (*x * (1. / SPATIAL_SCALE));
                }
            } else {
                let mut weights = [(0usize, 0.0_f32); 3];
                let count =
                    brir::project_direction_weights(position, &self.room_bed_dirs, &mut weights);
                for &(idx, w) in &weights[..count] {
                    let g = gain * w;
                    let dst = &mut self.room_bus[idx * n..(idx + 1) * n];
                    for (x, d) in pcm.iter().zip(dst) {
                        *d += g * (*x * (1. / SPATIAL_SCALE));
                    }
                }
            }
        }
        if !active[1] {
            return;
        }
        let world = if bed.is_some() {
            position
        } else {
            self.pose.translated(position)
        };
        let h = &self.config.hybrid;
        // Frontal dialogue protection belongs to the scene. Looking away
        // must not turn up the global room return.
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
        // Typically the protection ramp is stationary. Accumulate the
        // same room history even when the preview is currently muted.
        if step == 0. {
            let send_gain = first + step;
            for (x, send) in pcm.iter().zip(&mut self.send) {
                *send += send_gain * x;
            }
        } else {
            for (i, (x, send)) in pcm.iter().zip(&mut self.send).enumerate() {
                *send += (first + step * (i + 1) as u32 as f32) * x;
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

    pub fn process_block(
        &mut self,
        scene: &SceneFrame<'_>,
        l: &mut [f32],
        r: &mut [f32],
    ) -> Result<(), BinauralError> {
        self.render_scene(scene, &[], l, r)
    }

    // Keep the compiled worker's ordinary block path visible to its stack
    // audit. The empty native input is a compile-time constant on that path.
    #[inline(always)]
    fn render_scene(
        &mut self,
        scene: &SceneFrame<'_>,
        hoa_scenes: &[HoaSceneSlice<'_>],
        l: &mut [f32],
        r: &mut [f32],
    ) -> Result<(), BinauralError> {
        let lfe = self.validate(scene, l, r)?;
        if scene.discontinuity {
            self.reset();
        }
        self.pose = self.slot.try_load().unwrap_or(self.pose);
        let active = self.mixer.active();
        let multichannel_brir = active[2] && self.measured_multichannel();
        let stereo_brir = active[2] && self.measured_needs_stereo();
        if active[0] || stereo_brir {
            self.stereo.fill([0.; 2]);
        }
        if multichannel_brir {
            self.room_bus.fill(0.);
        }
        let direct = if active[1] {
            self.spatial.fill([0.; 2]);
            self.send.fill(0.);
            self.bus.begin(
                self.config.hybrid.hoa_order,
                self.config.hybrid.head_radius_m,
                &self.pose,
            );
            self.routes.commit(
                scene,
                self.config.hybrid.max_direct_objects,
                &self.pose,
                &mut self.bus,
                &mut self.spatial,
            )
        } else {
            0
        };
        for o in scene.objects {
            self.route(o.slot_id, o.raw_xyz_m, o.pcm, o.gain, None, active);
        }
        let mut beds = 0;
        for b in scene.beds {
            if b.channel != BedChannel::LowFrequency {
                beds += 1;
                self.route(
                    routing::bed_id(b.channel),
                    b.channel.direction(),
                    b.pcm,
                    1.,
                    Some(b.channel),
                    active,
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
            for x in &mut self.send {
                *x = flush_pcm(*x, (PCM_FLOOR * SPATIAL_SCALE).to_bits()) * (1. / SPATIAL_SCALE);
            }
            self.room.add(&self.send, &mut self.spatial);
            if self.head_swap_fade > 0 {
                // Smoothly fade in the newly swapped SOFA head over 20 ms equal-power,
                // then retire the outgoing head off the audio thread.
                for sample in &mut self.spatial {
                    if self.head_swap_fade > 0 {
                        let u = (mixer::FADE - self.head_swap_fade) as f32 / mixer::FADE as f32;
                        let w_new = (std::f32::consts::FRAC_PI_2 * u).sin();
                        sample[0] *= w_new;
                        sample[1] *= w_new;
                        self.head_swap_fade -= 1;
                    }
                }
                if self.head_swap_fade == 0
                    && self.retired_head.is_none()
                    && let Some(old) = self.outgoing_head.take()
                {
                    self.retired_head = Some(old);
                }
            }
        }
        self.protect.advance(scene.frames);
        if active[2]
            && let Some(brir) = &mut self.measured
        {
            let n = scene.frames;
            if brir.supports_multichannel() {
                let mut inputs: [&[f32]; brir::ROOM_CHANNELS] = [&[]; brir::ROOM_CHANNELS];
                for (c, slot) in inputs.iter_mut().enumerate() {
                    *slot = &self.room_bus[c * n..(c + 1) * n];
                }
                self.brir.fill([0.; 2]);
                brir.process_multichannel(&inputs, &self.pose, &mut self.brir);
            } else {
                self.brir.copy_from_slice(&self.stereo);
                brir.process(&mut self.brir);
            }
            // A custom room can violate the linear impulse response measured
            // at preparation. Keep failures out of the alignment history and
            // mark the discontinuity before accepting another scene.
            if self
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

            // Equal-power 20 ms crossfade when hot-reloading a Mode 3 BRIR room.
            if self.brir_swap_fade > 0
                && let Some(outgoing) = &mut self.outgoing_measured
            {
                if outgoing.supports_multichannel() {
                    let mut inputs: [&[f32]; brir::ROOM_CHANNELS] = [&[]; brir::ROOM_CHANNELS];
                    for (c, slot) in inputs.iter_mut().enumerate() {
                        *slot = &self.room_bus[c * n..(c + 1) * n];
                    }
                    self.outgoing_brir_buf.fill([0.; 2]);
                    outgoing.process_multichannel(&inputs, &self.pose, &mut self.outgoing_brir_buf);
                } else {
                    self.outgoing_brir_buf.copy_from_slice(&self.stereo);
                    outgoing.process(&mut self.outgoing_brir_buf);
                }
                self.outgoing_brir_alignment
                    .process(&mut self.outgoing_brir_buf);
                for (dst, &old) in self.brir.iter_mut().zip(&self.outgoing_brir_buf) {
                    if self.brir_swap_fade > 0 {
                        let u = (mixer::FADE - self.brir_swap_fade) as f32 / mixer::FADE as f32;
                        let angle = std::f32::consts::FRAC_PI_2 * u;
                        let w_old = angle.cos();
                        let w_new = angle.sin();
                        dst[0] = w_old * old[0] + w_new * dst[0];
                        dst[1] = w_old * old[1] + w_new * dst[1];
                        self.brir_swap_fade -= 1;
                    }
                }
                if self.brir_swap_fade == 0 && self.retired_room.is_none() {
                    let finished = self.outgoing_measured.take();
                    let mut old_align = mixer::Alignment::empty();
                    std::mem::swap(&mut old_align, &mut self.outgoing_brir_alignment);
                    self.retired_room = Some(RetiredRoom {
                        _room: finished,
                        _alignment: old_align,
                        _path: None,
                    });
                }
            }
        }
        if active[0] {
            self.cross.process(&mut self.stereo, &self.config.crossfeed);
            self.cross_alignment.process(&mut self.stereo);
        }
        self.mixer.mix(
            [&self.stereo, &self.spatial, &self.brir],
            &mut self.meter_input,
            lfe,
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
