#![forbid(unsafe_code)]
use std::sync::Arc;
pub mod crossfeed;
pub mod direct_path;
pub mod hoa_bus;
pub mod hptf;
pub mod hrtf;
pub mod metrics;
pub mod pose;
pub mod room;
pub mod scene;
pub mod sofa;
pub use pose::*;
pub use scene::*;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinauralMode {
    ReferenceCrossfeed = 0,
    DynamicHybridSpatial = 1,
    MeasuredControlRoomBrir = 2,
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
    pub head_pose_age_us: u64,
    pub mode_xfade_active: bool,
    pub measured_itd_us_front: f32,
    pub measured_ild_db: f32,
    pub measured_ic: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BinauralError {
    InvalidConfig(String),
    InvalidFrameLength { expected: usize, got: usize },
    NonFiniteInput,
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
                head_radius_m: 0.0875,
                near_field_dvf: false,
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
    }
}
const FADE: usize = 256;
const HISTORY: usize = 128;
// Each of the eight simultaneous capture lanes may have 160 objects.
const MAX_SCENE_OBJECTS: usize = 8 * MAX_DYNAMIC_OBJECTS + 8 * 12;
fn mode_weights(mode: BinauralMode) -> [f32; 3] {
    let mut w = [0.; 3];
    w[mode as usize] = 1.;
    w
}
pub struct BinauralEngine {
    config: BinauralConfig,
    slot: Arc<AtomicHeadPoseSlot>,
    pose: HeadPose,
    profile: Option<sofa::Profile>,
    voices: Vec<direct_path::Voice>,
    cross: crossfeed::Crossfeed,
    room: room::Room,
    measured: Option<Box<dyn room::MeasuredRoom>>,
    stereo: Vec<[f32; 2]>,
    spatial: Vec<[f32; 2]>,
    send: Vec<f32>,
    brir: Vec<[f32; 2]>,
    weights: [f32; 3],
    start: [f32; 3],
    fade: usize,
    meters: [metrics::Weight; 3],
    powers: [f64; 3],
    gains: [f32; 3],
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
        let profile = config
            .hybrid
            .sofa_path
            .as_deref()
            .map(sofa::Profile::load)
            .transpose()?;
        let n = config.block_frames;
        Ok(Self {
            profile,
            weights: mode_weights(config.mode),
            start: [0.; 3],
            fade: 0,
            slot,
            pose: HeadPose::default(),
            voices: vec![direct_path::Voice::default(); 2 * (MAX_SCENE_OBJECTS + MAX_BED_CHANNELS)],
            room: room::Room::new(&config.hybrid),
            measured,
            config,
            cross: Default::default(),
            stereo: vec![[0.; 2]; n],
            spatial: vec![[0.; 2]; n],
            send: vec![0.; n],
            brir: vec![[0.; 2]; n],
            meters: Default::default(),
            powers: [0.; 3],
            gains: [1.; 3],
            metrics: Default::default(),
        })
    }
    pub fn reset(&mut self) {
        self.voices.fill(Default::default());
        self.room.reset();
        self.cross = Default::default();
        if let Some(r) = &mut self.measured {
            r.reset();
        }
        self.pose = Default::default();
        self.fade = 0;
        self.weights = mode_weights(self.config.mode);
        self.metrics = Default::default();
        self.meters = Default::default();
        self.powers = [0.; 3];
        self.gains = [1.; 3];
    }
    /// Apply scalar settings only. Profile paths belong to construction.
    pub fn update(&mut self, c: &BinauralConfig) -> bool {
        if !c.valid()
            || c.block_frames != self.config.block_frames
            || (c.mode == BinauralMode::MeasuredControlRoomBrir && self.measured.is_none())
        {
            return false;
        }
        if self.config.mode != c.mode {
            self.fade = FADE;
            self.start = self.weights;
            self.config.mode = c.mode;
        }
        self.config.equal_loudness_match = c.equal_loudness_match;
        self.config.crossfeed = c.crossfeed.clone();
        self.config.brir.lfe_gain_db = c.brir.lfe_gain_db;
        let h = &mut self.config.hybrid;
        h.max_direct_objects = c.hybrid.max_direct_objects;
        h.hoa_order = c.hybrid.hoa_order;
        h.head_radius_m = c.hybrid.head_radius_m;
        h.lfe_gain_db = c.hybrid.lfe_gain_db;
        h.externalization = c.hybrid.externalization;
        h.drr_front_protect_db = c.hybrid.drr_front_protect_db;
        if h.room_dims_m != c.hybrid.room_dims_m || h.rt60_mid_s != c.hybrid.rt60_mid_s {
            h.room_dims_m = c.hybrid.room_dims_m;
            h.rt60_mid_s = c.hybrid.rt60_mid_s;
            self.room.configure(h);
        }
        true
    }
    pub fn tail_frames(&self) -> usize {
        let mut tail = HISTORY;
        if self.config.hybrid.externalization > 0.
            && (self.weights[1] > 0. || self.config.mode == BinauralMode::DynamicHybridSpatial)
        {
            tail = tail.max(self.room.tail());
        }
        if let Some(r) = &self.measured {
            tail = tail.max(r.tail_frames());
        }
        tail
    }
    pub fn metrics(&self) -> BinauralMetrics {
        self.metrics
    }
    fn route(
        &mut self,
        key: (u32, u64),
        position: [f64; 3],
        pcm: &[f32],
        gain: f32,
        direct: bool,
        pan: Option<f32>,
    ) {
        let [az, el, _] = spherical(self.pose.relative(position)).map(|x| x as f32);
        let h = &self.config.hybrid;
        let (kernel, taps) = if let Some(profile) = self.profile.as_ref().filter(|_| direct) {
            (profile.kernel(az, el, h.head_radius_m), hrtf::TAPS)
        } else {
            (
                hrtf::Kernel::synthetic(az, el, h.head_radius_m, (!direct).then_some(h.hoa_order)),
                2,
            )
        };
        let p = pan.unwrap_or_else(|| {
            let [a, e, _] = spherical(position);
            (a.sin() * e.cos()) as f32
        });
        let gl = gain * ((1. + p) * 0.5).sqrt();
        let gr = gain * ((1. - p) * 0.5).sqrt();
        let send = gain
            * 10f32.powf(-h.drr_front_protect_db / 20. * (az.cos() * el.cos()).max(0.).powi(4));
        for ((x, s), v) in pcm.iter().zip(&mut self.stereo).zip(&mut self.send) {
            s[0] += gl * x;
            s[1] += gr * x;
            *v += send * x;
        }
        let idx = self
            .voices
            .iter()
            .position(|v| v.key == Some(key))
            .or_else(|| self.voices.iter().position(|v| v.key.is_none()))
            .or_else(|| self.voices.iter().position(|v| !v.seen));
        if let Some(i) = idx {
            let voice = &mut self.voices[i];
            if voice.key != Some(key) {
                *voice = Default::default();
            }
            voice.render(pcm, gain, kernel, taps, &mut self.spatial);
            voice.key = Some(key);
            voice.remaining = HISTORY;
            voice.seen = true;
            voice.direct = direct;
        }
    }
    pub fn process_block(
        &mut self,
        scene: &SceneFrame<'_>,
        l: &mut [f32],
        r: &mut [f32],
    ) -> Result<(), BinauralError> {
        let n = self.config.block_frames;
        for got in [scene.frames, l.len(), r.len()] {
            if got != n {
                return Err(BinauralError::InvalidFrameLength { expected: n, got });
            }
        }
        if scene.objects.len() > MAX_SCENE_OBJECTS || scene.beds.len() > MAX_BED_CHANNELS {
            return Err(BinauralError::InvalidScene);
        }
        let check = |pcm: &[f32]| {
            if pcm.len() != n {
                return Err(BinauralError::InvalidFrameLength {
                    expected: n,
                    got: pcm.len(),
                });
            }
            if pcm.iter().any(|x| !x.is_finite() || x.abs() > 1e10) {
                return Err(BinauralError::NonFiniteInput);
            }
            Ok(())
        };
        let mut lfe = scene.lfe;
        let mut mask = 0;
        for b in scene.beds {
            check(b.pcm)?;
            let bit = b.channel as u32;
            if mask & bit != 0 {
                return Err(BinauralError::InvalidScene);
            }
            mask |= bit;
            if b.channel == BedChannel::LowFrequency && lfe.replace(b.pcm).is_some() {
                return Err(BinauralError::InvalidScene);
            }
        }
        if let Some(x) = lfe {
            check(x)?;
        }
        let mut rank = [(0usize, 0f32); MAX_SCENE_OBJECTS];
        for (i, o) in scene.objects.iter().enumerate() {
            check(o.pcm)?;
            if !o.gain.is_finite()
                || o.gain.abs() > 1e6
                || !o.raw_xyz_m.iter().all(|x| x.is_finite())
            {
                return Err(BinauralError::NonFiniteInput);
            }
            if o.slot_id >= 1 << 31 || scene.objects[..i].iter().any(|x| x.slot_id == o.slot_id) {
                return Err(BinauralError::InvalidScene);
            }
            let distance = spherical(o.raw_xyz_m)[2] as f32;
            let held = !scene.discontinuity
                && self
                    .voices
                    .iter()
                    .any(|v| v.direct && v.key == Some((o.slot_id, o.generation)));
            rank[i] = (
                i,
                o.pcm.iter().map(|v| v * v).sum::<f32>()
                    * o.gain.powi(2)
                    * (if held { 2. } else { 1. })
                    / distance.clamp(0.2, 10.),
            );
        }
        if scene.discontinuity {
            self.reset();
        }
        self.pose = self.slot.try_load().unwrap_or(self.pose);
        self.stereo.fill([0.; 2]);
        self.spatial.fill([0.; 2]);
        self.send.fill(0.);
        for v in &mut self.voices {
            v.seen = false;
        }
        let rank = &mut rank[..scene.objects.len()];
        rank.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let direct = rank.len().min(self.config.hybrid.max_direct_objects);
        for (k, &(i, _)) in rank.iter().enumerate() {
            let o = scene.objects[i];
            self.route(
                (o.slot_id, o.generation),
                o.raw_xyz_m,
                o.pcm,
                o.gain,
                k < direct,
                None,
            );
        }
        for b in scene.beds {
            let pan = match b.channel {
                BedChannel::LowFrequency => continue,
                BedChannel::FrontLeft => Some(1.),
                BedChannel::FrontRight => Some(-1.),
                _ => None,
            };
            self.route(
                (1 << 31 | b.channel as u32, 0),
                b.channel.direction(),
                b.pcm,
                1.,
                false,
                pan,
            );
        }
        for v in &mut self.voices {
            if !v.seen && v.remaining > 0 {
                v.drain(&mut self.spatial);
            }
        }
        self.room.add(
            &self.send,
            &mut self.spatial,
            self.config.hybrid.externalization,
        );
        if let Some(brir) = &mut self.measured {
            self.brir.copy_from_slice(&self.stereo);
            brir.process(&mut self.brir);
        }
        self.cross.process(&mut self.stereo, &self.config.crossfeed);
        let (ild, ic) = metrics::correlation(&self.spatial);
        self.metrics = BinauralMetrics {
            active_direct_objects: direct as u32,
            overflow_hoa_objects: (rank.len() - direct) as u32,
            active_bed_channels: mask.count_ones(),
            measured_ild_db: ild,
            measured_ic: ic,
            ..Default::default()
        };
        self.mix(l, r, lfe);
        Ok(())
    }
    fn mix(&mut self, l: &mut [f32], r: &mut [f32], lfe: Option<&[f32]>) {
        let target = mode_weights(self.config.mode);
        let lfe_gain = 10f32.powf(self.config.hybrid.lfe_gain_db / 20.);
        let brir_gain = 10f32.powf(self.config.brir.lfe_gain_db / 20.);
        for i in 0..l.len() {
            if self.fade > 0 {
                self.fade -= 1;
                let a = 0.5 + 0.5 * (std::f32::consts::PI * self.fade as f32 / FADE as f32).cos();
                self.weights =
                    std::array::from_fn(|j| self.start[j] + (target[j] - self.start[j]) * a);
            }
            let frames = [self.stereo[i], self.spatial[i], self.brir[i]];
            let bass =
                lfe.map_or(0., |x| x[i]) * (lfe_gain + (brir_gain - lfe_gain) * self.weights[2]);
            let mut out = [bass; 2];
            for (j, x) in frames.into_iter().enumerate() {
                let e = self.meters[j].energy(x);
                self.powers[j] += (e - self.powers[j]) / 19200.;
                let desired = if self.config.equal_loudness_match
                    && self.powers[j] > 1e-9
                    && self.powers[0] > 1e-9
                {
                    (self.powers[0] / self.powers[j]).sqrt().clamp(0.5, 2.) as f32
                } else {
                    1.
                };
                self.gains[j] += (desired - self.gains[j]) / 2400.;
                for (y, x) in out.iter_mut().zip(x) {
                    *y += x * self.gains[j] * self.weights[j];
                }
            }
            [l[i], r[i]] = out;
        }
        self.metrics.mode_xfade_active = self.fade > 0;
    }
}
