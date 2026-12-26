//! Additive headphone ABI. File access and FFT planning are confined to creation.
use super::*;
use crate::convolution::{ConvolverBank, parse_wav_bytes};
use nsp_binaural::{self as b, Snapshot, profile_file::ProfileKind, room::MeasuredRoom};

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
impl NativeBinauralConfig {
    // Only the size/version prefix is guaranteed for a caller using a different ABI.
    pub(super) unsafe fn checked_ref<'a>(ptr: *const Self) -> Option<&'a Self> {
        if ptr.is_null() || !ptr.is_aligned() {
            return None;
        }
        let [size, version] = unsafe { ptr.cast::<[u32; 2]>().read() };
        if size as usize != std::mem::size_of::<Self>() || version != 1 {
            return None;
        }
        unsafe { ptr.as_ref() }
    }

    fn settings(&self) -> Option<[u64; 16]> {
        if self.size as usize != std::mem::size_of::<Self>()
            || self.version != 1
            || self.mode > 2
            || self.match_loudness > 1
            || self.max_direct > 64
            || !(3..=4).contains(&self.order)
        {
            return None;
        }
        let mut w = [0; 16];
        w[..4].copy_from_slice(&[
            self.mode.into(),
            self.match_loudness.into(),
            self.max_direct.into(),
            self.order.into(),
        ]);
        for (v, x) in w[4..].iter_mut().zip([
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
        config(w).valid().then_some(w)
    }
}
fn config(w: [u64; 16]) -> b::BinauralConfig {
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
    h.head_radius_m = f(4) / 1000.;
    h.externalization = f(5);
    h.rt60_mid_s = f(6);
    h.room_dims_m = [f(7), f(8), f(9)];
    h.drr_front_protect_db = f(10);
    h.lfe_gain_db = f(11);
    cfg.brir.lfe_gain_db = f(11);
    cfg
}
pub(super) struct BinauralLiveControl {
    pose: Arc<b::AtomicHeadPoseSlot>,
    settings: Snapshot<16>,
    metrics: Snapshot<8>,
    has_room: bool,
}
impl BinauralLiveControl {
    pub(super) fn prepare_settings(&self, n: &NativeBinauralConfig) -> Option<[u64; 16]> {
        if !n.sofa.is_null() || !n.brir.is_null() || (n.mode == 2 && !self.has_room) {
            return None;
        }
        n.settings()
    }

    // Only control-thread writers can contend. The renderer reads once per block.
    pub(super) fn publish_settings(&self, words: [u64; 16]) {
        while !self.settings.publish(words) {
            thread::yield_now();
        }
    }
}

// A zeroed snapshot would look like a rendered crossfeed block.
const NO_METRICS: [u64; 8] = [0, 0, 0, 0, 0, 0, 0, u64::MAX];

struct Matrix(ConvolverBank);
impl MeasuredRoom for Matrix {
    fn tail_frames(&self) -> usize {
        self.0.tail_frames() as usize
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn process(&mut self, stereo: &mut [[f32; 2]]) {
        for [l, r] in stereo {
            let a = self.0.process_sample(0, *l);
            let b = self.0.process_sample(1, *l);
            let c = self.0.process_sample(2, *r);
            let d = self.0.process_sample(3, *r);
            *l = a + c;
            *r = b + d;
        }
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
                pcm: SceneIngest::block(
                    input.compact.as_ref().map(|x| &x.0),
                    &input.pcm,
                    input.n,
                    slot,
                ),
            });
        }
        // SAFETY: objects.len() == slots.len(), and every write succeeded.
        Ok(unsafe { objects.assume_init_ref() })
    }
}

pub(super) struct Stage {
    pub(super) ingest: SceneIngest,
    pub(super) live: Arc<BinauralLiveControl>,
    engine: b::BinauralEngine,
    lanes: StageLaneState,
    planar: Vec<f32>,
    objects: ObjectScratch,
    last: [u64; 16],
}
impl Stage {
    unsafe fn new(native: &NativeBinauralConfig, compact: bool) -> Result<Self, String> {
        let last = native.settings().ok_or("Invalid binaural configuration")?;
        let mut cfg = config(last);
        let path = |p: *const c_char, kind: ProfileKind| -> Result<Option<String>, String> {
            if p.is_null() {
                return Ok(None);
            }
            let s = unsafe { CStr::from_ptr(p) }
                .to_str()
                .map_err(|e| e.to_string())?;
            kind.validate(s).map_err(|e| e.to_string())?;
            Ok(Some(s.into()))
        };
        cfg.hybrid.sofa_path = path(native.sofa, ProfileKind::Sofa)?;
        cfg.brir.brir_path = path(native.brir, ProfileKind::Brir)?;
        let room = if let Some(file) = &cfg.brir.brir_path {
            let bytes = ProfileKind::Brir.read(file).map_err(|e| e.to_string())?;
            let wav = parse_wav_bytes(&bytes).map_err(|e| e.to_string())?;
            if wav.channels.len() != 4 {
                return err("BRIR WAV must have four channels (LL, LR, RL, RR)");
            }
            let ir = wav
                .channels
                .iter()
                .map(|ch| Some(ch.as_slice()))
                .collect::<Vec<_>>();
            Some(Box::new(Matrix(
                ConvolverBank::from_impulses(&ir, true, 0.).map_err(|e| e.to_string())?,
            )) as Box<dyn MeasuredRoom>)
        } else {
            None
        };
        let pose = Arc::new(b::AtomicHeadPoseSlot::new());
        let live = Arc::new(BinauralLiveControl {
            pose: pose.clone(),
            settings: Snapshot::new(last),
            metrics: Snapshot::new(NO_METRICS),
            has_room: room.is_some(),
        });
        let engine = b::BinauralEngine::with_room(cfg, pose, room).map_err(|e| format!("{e:?}"))?;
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
            live,
            lanes: Default::default(),
            planar: vec![0.; 960],
            last,
        })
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
        if out.len() != 960 {
            return err("Expected 480 stereo frames");
        }
        if let Some(w) = self.live.settings.read()
            && w != self.last
            && self.engine.update(&config(w))
        {
            self.last = w;
        }
        let planar = &mut self.planar[..];
        let engine = &mut self.engine;
        let lanes = &mut self.lanes;
        let scratch = &mut self.objects;
        let render = |input: &SceneIngest, block: DecodedBlock<'_>| {
            let objects = scratch.gather(input, block.dynamic)?;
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
                let pcm = &input.bed_samples()[i * 480..(i + 1) * 480];
                if channel == b::BedChannel::LowFrequency {
                    lfe = Some(pcm);
                } else {
                    beds[count] = b::BedSlice { channel, pcm };
                    count += 1;
                }
            }
            let discontinuity = lanes.should_reset(block.discontinuity, 480, engine.tail_frames());
            let frame = b::SceneFrame {
                seq,
                frames: 480,
                discontinuity,
                objects,
                beds: &beds[..count],
                lfe,
            };
            let (l, r) = planar.split_at_mut(480);
            engine
                .process_block(&frame, l, r)
                .map_err(|e| format!("Binaural render: {e:?}"))?;
            Ok(planar)
        };
        let pcm = self
            .ingest
            .decode_sources(seq, sources, Some(tap), unified, upmix, render)?;
        for (i, row) in out.chunks_exact_mut(2).enumerate() {
            row.copy_from_slice(&[pcm[i], pcm[480 + i]]);
        }
        let m = self
            .engine
            .metrics_at(if self.engine.pose_timestamp_ns() != 0 {
                qpc_ns()
            } else {
                0
            });
        self.live.metrics.publish([
            m.active_direct_objects.into(),
            m.overflow_hoa_objects.into(),
            m.active_bed_channels.into(),
            m.mode_xfade_active.into(),
            m.head_pose_age_us,
            m.measured_ild_db.to_bits().into(),
            m.measured_ic.to_bits().into(),
            self.last[0],
        ]);
        Ok(Some(pcm))
    }
    pub(super) fn finish(&mut self) -> Result<Vec<f32>, String> {
        // A pipeline can fail to start after binding its output callback.
        // An unused renderer has no delay memory to drain or publish.
        if self.ingest.mapping.frames == 0 {
            return Ok(Vec::new());
        }
        let n = self.engine.tail_frames();
        let mut tail = Vec::with_capacity(n * 2);
        let frame = b::SceneFrame {
            seq: 0,
            frames: 480,
            discontinuity: false,
            objects: &[],
            beds: &[],
            lfe: None,
        };
        for offset in (0..n).step_by(480) {
            let (l, r) = self.planar.split_at_mut(480);
            self.engine
                .process_block(&frame, l, r)
                .map_err(|e| format!("{e:?}"))?;
            for i in 0..(n - offset).min(480) {
                tail.extend([l[i], r[i]]);
            }
        }
        Ok(tail)
    }
}

/// Bit 0 enables extended static beds. Bit 1 enables coordinated v4 output reloads.
#[unsafe(no_mangle)]
pub extern "C" fn nsp_pipeline_binaural_capabilities() -> u32 {
    (1 << 0) | (1 << 1)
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
        let native = unsafe { NativeBinauralConfig::checked_ref(native) }
            .ok_or("Invalid binaural configuration header")?;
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
        let Some(words) = (unsafe { NativeBinauralConfig::checked_ref(native) })
            .and_then(|n| live.prepare_settings(n))
        else {
            return -1;
        };
        // control() already checked this handle. Use the same control-only
        // serialization as the coordinated v4 output reload.
        let pipeline = unsafe { &*p.cast::<Pipeline>() };
        let _update = pipeline
            .output_updates
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        live.publish_settings(words);
        0
    })
    .unwrap_or(-1000)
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
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_binaural_metrics(
    p: *mut c_void,
    out: *mut NativeBinauralMetrics,
) -> i32 {
    catch_unwind(|| {
        if out.is_null() || !out.is_aligned() {
            return -1;
        }
        let Some(w) = (unsafe { control(p) }).and_then(|c| c.metrics.read()) else {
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
            age_us: w[4],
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

    fn native() -> NativeBinauralConfig {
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

    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { nsp_pipeline_destroy(self.0) }
        }
    }
    impl Handle {
        fn new(cfg: &NativeBinauralConfig, unified: u32, profile: u32) -> Self {
            let p = unsafe {
                nsp_pipeline_create_binaural_live(4, c"".as_ptr(), 0, cfg, unified, profile, null())
            };
            assert!(!p.is_null());
            Self(p)
        }

        fn finish(&self) -> String {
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
        assert_eq!(bits & 1, 1, "extended static bed and PCM input");
        assert_eq!(bits & 2, 2, "coordinated v4 output reload");
        assert_eq!(size_of::<NativeBinauralConfig>(), 88);
        assert_eq!(std::mem::offset_of!(NativeBinauralConfig, sofa), 72);
        assert_eq!(size_of::<b::HeadPose>(), 48);
        assert_eq!(std::mem::offset_of!(b::HeadPose, timestamp_ns), 32);
        assert_eq!(size_of::<NativeBinauralMetrics>(), 40);
        assert_eq!(std::mem::offset_of!(NativeBinauralMetrics, mode), 32);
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
        let crossfeed = NativeBinauralConfig {
            mode: 0,
            ..native()
        };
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
        for settings in [null(), &missing_room, &changed_profile] {
            assert_eq!(
                prepare(&next, settings, &snapshot).0,
                ERR_INVALID_BINAURAL_CONFIG
            );
        }
        let bad_dsp = Config {
            master: f64::NAN,
            ..next
        };
        assert_ne!(prepare(&bad_dsp, &crossfeed, &snapshot).0, 0);
        let bad_ir = ConvolutionSnapshot {
            channels: 12,
            bank: None,
        };
        assert_eq!(
            prepare(&next, &crossfeed, &bad_ir).0,
            crate::convolution::ERR_CHANNEL_MISMATCH
        );
        let (rc, discarded) = prepare(&next, &crossfeed, &snapshot);
        assert_eq!(rc, 0);
        unsafe { nsp_pipeline_discard_output_reload(discarded) };
        assert_eq!(live.settings.read(), native().settings());

        let (rc, accepted) = prepare(&next, &crossfeed, &snapshot);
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
        assert_eq!(live.settings.read(), native().settings());
        assert_eq!(unsafe { nsp_pipeline_commit_output_reload(accepted) }, 0);
        assert_eq!(live.settings.read(), crossfeed.settings());
        let [left, right] = probe();
        assert!((left + 0.125).abs() < 1e-5 && (right - 0.0625).abs() < 1e-5);
        assert_ne!(prepare(&initial, &native(), &bad_ir).0, 0);
        assert_eq!(live.settings.read(), crossfeed.settings());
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
            let (rc_a, a) = prepare(&next, &crossfeed, &wet);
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
            let expected = if settings == crossfeed.settings() {
                [left, right]
            } else {
                assert_eq!(settings, native().settings());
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
            assert_eq!(live.settings.read(), cfg.settings());
            let data = packet();
            assert_eq!(nsp_pipeline_submit(p, 0, 3, data.as_ptr(), data.len()), 0);
        }
        let report = pipe.finish();
        assert!(report.contains(r#""passed":true"#), "{report}");
        assert!(report.contains(r#""renderer":"binaural""#));
        assert!(report.contains(r#""rendererDelayFrames":48,"#));
        assert!(report.contains(r#""outputChannels":2"#));
        assert_eq!(unsafe { nsp_pipeline_binaural_metrics(p, &mut metrics) }, 0);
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
}
