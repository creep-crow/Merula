#![forbid(unsafe_code)]
use std::sync::Arc;
pub mod crossfeed;
pub mod direct_path;
pub mod hoa_bus;
pub mod hptf;
pub mod hrtf;
pub mod metrics;
mod mixer;
pub mod pose;
pub mod profile_file;
pub mod room;
mod routing;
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
            && self
                .brir
                .decay_trim_s
                .is_none_or(|t| t.is_finite() && t >= 0.)
    }
}
const HISTORY: usize = 128;
const MAX_SCENE_OBJECTS: usize = 8 * (MAX_DYNAMIC_OBJECTS + MAX_BED_CHANNELS);
pub struct BinauralEngine {
    config: BinauralConfig,
    slot: Arc<AtomicHeadPoseSlot>,
    pose: HeadPose,
    profile: Option<sofa::Profile>,
    front_itd_us_per_m: f32,
    routes: routing::Routes,
    cross: crossfeed::Crossfeed,
    room: room::Room,
    measured: Option<Box<dyn room::MeasuredRoom>>,
    stereo: Vec<[f32; 2]>,
    spatial: Vec<[f32; 2]>,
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
        let front_itd_us_per_m = profile.as_ref().map_or(0., |p| {
            p.kernel(0., 0., 0.0875).itd * 1e6 / (SAMPLE_RATE_HZ as f32 * 0.0875)
        });
        let (measured_gain, measured_onset) = if let Some(room) = measured.as_deref_mut() {
            mixer::calibrate(room, n).ok_or_else(|| {
                BinauralError::BrirLoadFailed("Silent or non-finite measured room response".into())
            })?
        } else {
            (1., 0)
        };
        Ok(Self {
            profile,
            front_itd_us_per_m,
            mixer: mixer::Mixer::new(&config, measured_gain, measured_onset),
            cross_alignment: mixer::Alignment::new(0),
            brir_alignment: mixer::Alignment::new(measured_onset),
            protect: mixer::Ramp::new(config.hybrid.drr_front_protect_db),
            meter_input: vec![[0.; 2]; n],
            slot,
            pose: HeadPose::default(),
            routes: routing::Routes::new(),
            room: room::Room::new(&config.hybrid),
            measured,
            config,
            cross: Default::default(),
            stereo: vec![[0.; 2]; n],
            spatial: vec![[0.; 2]; n],
            send: vec![0.; n],
            brir: vec![[0.; 2]; n],
            metrics: Default::default(),
        })
    }
    pub fn reset(&mut self) {
        self.routes.reset();
        self.room.reset();
        self.cross = Default::default();
        if let Some(r) = &mut self.measured {
            r.reset();
        }
        self.pose = Default::default();
        self.mixer.reset(&self.config);
        self.cross_alignment.reset();
        self.brir_alignment.reset();
        self.protect = mixer::Ramp::new(self.config.hybrid.drr_front_protect_db);
        self.metrics = Default::default();
    }

    /// Apply scalar settings only. Omitted file paths mean keep the prepared
    /// assets. A different asset requires a new control-thread preparation.
    pub fn update(&mut self, c: &BinauralConfig) -> bool {
        if !c.valid()
            || c.block_frames != self.config.block_frames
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
            tail = tail.max(HISTORY).max(self.room.tail());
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
        let [world_az, world_el, _] = spherical(position);
        if active[0] || active[2] {
            let pan = match bed {
                Some(BedChannel::FrontLeft) => 1.,
                Some(BedChannel::FrontRight) => -1.,
                _ => (world_az.sin() * world_el.cos()) as f32,
            };
            let gl = gain * ((1. + pan) * 0.5).sqrt();
            let gr = gain * ((1. - pan) * 0.5).sqrt();
            for (x, s) in pcm.iter().zip(&mut self.stereo) {
                s[0] += gl * x;
                s[1] += gr * x;
            }
        }
        if !active[1] {
            return;
        }
        let point = if bed.is_some() {
            self.pose.relative_direction(position)
        } else {
            self.pose.relative(position)
        };
        let [az, el, _] = spherical(point).map(|x| x as f32);
        let h = &self.config.hybrid;
        // Frontal dialogue protection belongs to the scene. Looking away
        // must not turn up the global room return.
        let coeff = -0.05 * ((world_az.cos() * world_el.cos()) as f32).max(0.).powi(4);
        let first = gain * 10f32.powf(coeff * self.protect.value(0));
        let last = gain * 10f32.powf(coeff * self.protect.value(pcm.len()));
        let step = (last - first) / pcm.len() as f32;
        for (i, (x, send)) in pcm.iter().zip(&mut self.send).enumerate() {
            *send += (first + step * (i + 1) as f32) * x;
        }
        if let Some((v, direct)) = self.routes.voice(id) {
            let used_sofa = self.profile.is_some() && direct;
            let hoa_order = (!direct).then_some(h.hoa_order);
            let key = direct_path::LookupKey::new(az, el, h.head_radius_m, used_sofa, hoa_order);
            let (kernel, taps) = if let Some(cached) = v.cached_kernel(key) {
                cached
            } else {
                let resolved = if let Some(profile) = self.profile.as_ref().filter(|_| direct) {
                    (profile.kernel(az, el, h.head_radius_m), hrtf::TAPS)
                } else {
                    (
                        hrtf::Kernel::synthetic(az, el, h.head_radius_m, hoa_order),
                        2,
                    )
                };
                v.set_cache_key(key);
                resolved
            };
            v.render(pcm, gain, kernel, taps, &mut self.spatial);
            v.remaining = HISTORY;
        }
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
            if pcm.iter().any(|x| !x.is_finite() || x.abs() > 1e10) {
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
                || o.gain.abs() > 1e6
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
        let lfe = self.validate(scene, l, r)?;
        if scene.discontinuity {
            self.reset();
        }
        self.pose = self.slot.try_load().unwrap_or(self.pose);
        let active = self.mixer.active();
        if active[0] || active[2] {
            self.stereo.fill([0.; 2]);
        }
        let direct = if active[1] {
            self.spatial.fill([0.; 2]);
            self.send.fill(0.);
            self.routes.commit(
                scene,
                self.config.hybrid.max_direct_objects,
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
            self.room.add(&self.send, &mut self.spatial);
        }
        self.protect.advance(scene.frames);
        if active[2]
            && let Some(brir) = &mut self.measured
        {
            self.brir.copy_from_slice(&self.stereo);
            brir.process(&mut self.brir);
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
        assert_eq!(engine.routes.voice(1).unwrap().0.cache_hits(), 0);
        assert!(engine.is_direct_object(1, 1));

        // Block 2: identical (az, el, head_radius_m, direct) -> cache hit.
        run_one(&mut engine, [0., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice(1).unwrap().0.cache_hits(), 1);
        let steady_l = l;
        let steady_r = r;

        // Block 3: still identical -> second cache hit and identical steady-state output.
        run_one(&mut engine, [0., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice(1).unwrap().0.cache_hits(), 2);
        assert_eq!(l, steady_l);
        assert_eq!(r, steady_r);

        // Block 4: direction changes -> cache miss.
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice(1).unwrap().0.cache_hits(), 2);

        // Block 5: unchanged new direction -> cache hit.
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice(1).unwrap().0.cache_hits(), 3);

        // Block 6: head_radius_m changes -> cache miss.
        cfg.hybrid.head_radius_m = 0.095;
        assert!(engine.update(&cfg));
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice(1).unwrap().0.cache_hits(), 3);

        // Block 7: direct routing changes (SOFA -> synthetic HOA) -> cache miss.
        cfg.hybrid.max_direct_objects = 0;
        assert!(engine.update(&cfg));
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert!(!engine.is_direct_object(1, 1));
        assert_eq!(engine.routes.voice(1).unwrap().0.cache_hits(), 3);

        // Block 8: unchanged HOA -> cache hit.
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice(1).unwrap().0.cache_hits(), 4);

        // Block 9: hoa_order changes (3 -> 4) -> cache miss.
        cfg.hybrid.hoa_order = 4;
        assert!(engine.update(&cfg));
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice(1).unwrap().0.cache_hits(), 4);

        // Block 10: switch back to SOFA direct -> cache miss.
        cfg.hybrid.max_direct_objects = 16;
        assert!(engine.update(&cfg));
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert!(engine.is_direct_object(1, 1));
        assert_eq!(engine.routes.voice(1).unwrap().0.cache_hits(), 4);

        // Block 11: reset() clears voice pool and invalidates cache.
        engine.reset();
        run_one(&mut engine, [1., 1., 0.], &mut l, &mut r);
        assert_eq!(engine.routes.voice(1).unwrap().0.cache_hits(), 0);
    }

    #[test]
    #[ignore]
    fn bench_static_voice_cache_overhead() {
        use std::hint::black_box;
        use std::time::Instant;

        let mut voice = direct_path::Voice::default();
        let key = direct_path::LookupKey::new(0.4, 0.2, 0.0875, true, None);
        voice.set_cache_key(key);
        for &voices in &[16usize, 64] {
            let iters = 100_000usize;
            let t0 = Instant::now();
            let mut acc = 0.0_f32;
            for _ in 0..iters {
                for _ in 0..voices {
                    let (k, _) = voice.cached_kernel(black_box(key)).unwrap();
                    acc += k.itd;
                }
            }
            let us = t0.elapsed().as_secs_f64() * 1e6 / iters as f64;
            black_box(acc);
            eprintln!("static cache hit voices={voices:2}: {us:.4} us/block");
        }
    }
}
