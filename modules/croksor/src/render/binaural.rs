//! Additive headphone ABI. File access and FFT planning are confined to creation.
use super::*;
use crate::convolution::{ConvolverBank, load_wav_file};
use nsp_binaural::{self as b, Snapshot, room::MeasuredRoom};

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
pub(super) struct Stage {
    pub(super) ingest: SceneIngest,
    pub(super) live: Arc<BinauralLiveControl>,
    engine: b::BinauralEngine,
    lanes: StageLaneState,
    planar: Vec<f32>,
    last: [u64; 16],
}
impl Stage {
    unsafe fn new(native: &NativeBinauralConfig, compact: bool) -> Result<Self, String> {
        let last = native.settings().ok_or("Invalid binaural configuration")?;
        let mut cfg = config(last);
        let path = |p: *const c_char| -> Result<Option<String>, String> {
            if p.is_null() {
                return Ok(None);
            }
            let s = unsafe { CStr::from_ptr(p) }
                .to_str()
                .map_err(|e| e.to_string())?;
            if !std::path::Path::new(s).is_absolute() {
                return err("Expected an absolute profile path");
            }
            Ok(Some(s.into()))
        };
        cfg.hybrid.sofa_path = path(native.sofa)?;
        cfg.brir.brir_path = path(native.brir)?;
        let room = if let Some(file) = &cfg.brir.brir_path {
            let wav = load_wav_file(file.as_ref()).map_err(|e| e.to_string())?;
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
            metrics: Snapshot::new([0; 8]),
            has_room: room.is_some(),
        });
        let engine = b::BinauralEngine::with_room(cfg, pose, room).map_err(|e| format!("{e:?}"))?;
        Ok(Self {
            ingest: SceneIngest::new(480, false, !compact),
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
        let render = |input: &SceneIngest, block: DecodedBlock<'_>| {
            let mut objects = [b::ObjectSlice {
                slot_id: 0,
                generation: 0,
                gain: 1.,
                raw_xyz_m: [0.; 3],
                pcm: &[],
            }; RENDER_SLOTS];
            let mut beds = [b::BedSlice {
                channel: b::BedChannel::FrontLeft,
                pcm: &[],
            }; 11];
            let mut count = 0;
            for (dst, &slot) in objects.iter_mut().zip(block.dynamic) {
                let state = input.states[slot];
                *dst = b::ObjectSlice {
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
                };
            }
            let mut lfe = None;
            for (i, channel) in b::BedChannel::BED_714.into_iter().enumerate() {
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
                objects: &objects[..block.dynamic.len()],
                beds: &beds[..count],
                lfe,
            };
            let (l, r) = planar.split_at_mut(480);
            engine
                .process_block(&frame, l, r)
                .map_err(|e| format!("Binaural render: {e:?}"))?;
            Ok(planar)
        };
        let pcm = if self.ingest.compact.is_some() {
            self.ingest.decode_sources::<COMPACT_SLOTS>(
                seq,
                sources,
                Some(tap),
                unified,
                upmix,
                render,
            )?
        } else {
            self.ingest.decode_sources::<RENDER_SLOTS>(
                seq,
                sources,
                Some(tap),
                unified,
                upmix,
                render,
            )?
        };
        for (i, row) in out.chunks_exact_mut(2).enumerate() {
            row.copy_from_slice(&[pcm[i], pcm[480 + i]]);
        }
        let m = self.engine.metrics();
        let ts = self.live.pose.load().timestamp_ns;
        self.live.metrics.publish([
            m.active_direct_objects.into(),
            m.overflow_hoa_objects.into(),
            m.active_bed_channels.into(),
            m.mode_xfade_active.into(),
            if ts == 0 {
                0
            } else {
                qpc_ns().saturating_sub(ts) / 1000
            },
            m.measured_ild_db.to_bits().into(),
            m.measured_ic.to_bits().into(),
            self.last[0],
        ]);
        Ok(Some(pcm))
    }
    pub(super) fn finish(&mut self) -> Result<Vec<f32>, String> {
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
        || native.is_null()
        || record > 1
        || unified > 1
        || profile > 1
        || (unified == 0 && (profile != 0 || !upmix.is_null()))
    {
        return std::ptr::null_mut();
    }
    catch_unwind(|| -> Result<*mut c_void, String> {
        let mut stage = unsafe { Stage::new(&*native, profile == 1) }?;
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
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|e| e.to_string())?;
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
    })
    .ok()
    .and_then(|r| {
        r.map_err(|e| eprintln!("Binaural initialization failed: {e}"))
            .ok()
    })
    .unwrap_or(std::ptr::null_mut())
}
unsafe fn control<'a>(p: *mut c_void) -> Option<&'a BinauralLiveControl> {
    unsafe { p.cast::<Pipeline>().as_ref() }?
        .live_binaural
        .as_deref()
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_set_head_pose(
    p: *mut c_void,
    pose: *const b::HeadPose,
) -> i32 {
    let (Some(live), Some(x)) = (unsafe { control(p) }, unsafe { pose.as_ref() }) else {
        return -1;
    };
    if live.pose.publish(*x) { 0 } else { -1 }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_update_binaural_config(
    p: *mut c_void,
    native: *const NativeBinauralConfig,
) -> i32 {
    let (Some(live), Some(n)) = (unsafe { control(p) }, unsafe { native.as_ref() }) else {
        return -1;
    };
    if !n.sofa.is_null() || !n.brir.is_null() || n.mode == 2 && !live.has_room {
        return -1;
    }
    if n.settings().is_some_and(|w| live.settings.publish(w)) {
        0
    } else {
        -1
    }
}
#[repr(C)]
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
    let (Some(w), Some(m)) = (
        unsafe { control(p) }.and_then(|c| c.metrics.read()),
        unsafe { out.as_mut() },
    ) else {
        return -1;
    };
    *m = NativeBinauralMetrics {
        direct: w[0] as u32,
        overflow: w[1] as u32,
        beds: w[2] as u32,
        fading: w[3] as u32,
        age_us: w[4],
        ild_db: f32::from_bits(w[5] as u32),
        ic: f32::from_bits(w[6] as u32),
        mode: w[7] as u32,
    };
    0
}
