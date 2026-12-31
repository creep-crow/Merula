//! Lock-free, best-effort stereo tap for the low-rate Binaspect analyzer.
//!
//! Render-thread work is limited to copying a bounded stereo chunk into an
//! SPSC ring. FFTs, histogram accumulation and snapshot publication stay on
//! the worker thread.
use rustfft::{FftPlanner, num_complex::Complex};
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const BLOCK_SAMPLES: usize = 960;
const SLOTS: usize = 16;
const ANALYSIS_SIZE: usize = 4096;
const RING_CAP: usize = ANALYSIS_SIZE * 2;
const RING_MASK: usize = RING_CAP - 1;
const HOP_SIZE: usize = 1024;
const ANALYSIS_FRAMES: usize = 4800;
const RMS_GATE: f64 = 0.017_782_794_100_389_23;
pub const FLAG_POSE_VALID: u32 = 0x01;
pub const FLAG_POSE_STALE: u32 = 0x02;
pub const FLAG_EXT_METRICS: u32 = 0x20;

const _: () = assert!(SLOTS.is_power_of_two());
const _: () = assert!(ANALYSIS_SIZE.is_power_of_two());
const _: () = assert!(RING_CAP.is_power_of_two());

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NativeBinaspectSnapshotV1 {
    pub size: u32,
    pub version: u32,
    pub sequence: u64,
    pub mode: u32,
    pub tap_point: u32,
    pub flags: u32,
    pub valid_ratio_q16: u32,
    pub frames_analyzed: u64,
    pub dropped_blocks: u64,
    pub itd_hist: [u16; 400],
    pub ilr_hist: [u16; 400],
    pub itd_spect_diff_q8: [i16; 400],
    pub direct_pose_quat_xyzw: [f32; 4],
    pub direct_pose_pos_xyz_m: [f32; 3],
    pub reserved: u32,
    pub pose_age_us: u64,
}

impl Default for NativeBinaspectSnapshotV1 {
    fn default() -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            version: 1,
            sequence: 0,
            mode: 0,
            tap_point: 0,
            flags: 0,
            valid_ratio_q16: 0,
            frames_analyzed: 0,
            dropped_blocks: 0,
            itd_hist: [0; 400],
            ilr_hist: [0; 400],
            itd_spect_diff_q8: [0; 400],
            direct_pose_quat_xyzw: [0., 0., 0., 1.],
            direct_pose_pos_xyz_m: [0.; 3],
            reserved: 0,
            pose_age_us: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NativeBinaspectSnapshotV2 {
    pub size: u32,
    pub version: u32,
    pub sequence: u64,
    pub mode: u32,
    pub tap_point: u32,
    pub flags: u32,
    pub valid_ratio_q16: u32,
    pub frames_analyzed: u64,
    pub dropped_blocks: u64,
    pub itd_hist: [u16; 400],
    pub ilr_hist: [u16; 400],
    pub itd_spect_diff_q8: [i16; 400],
    pub direct_pose_quat_xyzw: [f32; 4],
    pub direct_pose_pos_xyz_m: [f32; 3],
    pub reserved: u32,
    pub pose_age_us: u64,
    pub band_ic_low_q15: i16,
    pub band_ic_high_q15: i16,
    pub spectral_entropy_q16: u16,
    pub zero_lag_ic_q15: i16,
}

/// Small, additive background metric readout. The existing v1/v2 Binaspect
/// payloads remain byte-for-byte stable, while callers that need the true
/// interaural lag can opt into this compact side channel instead of requiring
/// a large v3 histogram ABI.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeBinaspectIaccSnapshotV1 {
    pub size: u32,
    pub version: u32,
    pub sequence: u64,
    pub iacc_q15: i16,
    pub iacc_lag_us: i32,
    pub valid_hops: u32,
    pub reserved: u32,
}

impl Default for NativeBinaspectIaccSnapshotV1 {
    fn default() -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            version: 1,
            sequence: 0,
            iacc_q15: 0,
            iacc_lag_us: 0,
            valid_hops: 0,
            reserved: 0,
        }
    }
}

impl Default for NativeBinaspectSnapshotV2 {
    fn default() -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            version: 2,
            sequence: 0,
            mode: 0,
            tap_point: 0,
            flags: FLAG_EXT_METRICS,
            valid_ratio_q16: 0,
            frames_analyzed: 0,
            dropped_blocks: 0,
            itd_hist: [0; 400],
            ilr_hist: [0; 400],
            itd_spect_diff_q8: [0; 400],
            direct_pose_quat_xyzw: [0., 0., 0., 1.],
            direct_pose_pos_xyz_m: [0.; 3],
            reserved: 0,
            pose_age_us: 0,
            band_ic_low_q15: 0,
            band_ic_high_q15: 0,
            spectral_entropy_q16: 0,
            zero_lag_ic_q15: 0,
        }
    }
}

const _: () = {
    assert!(std::mem::size_of::<NativeBinaspectSnapshotV1>() == 2_488);
    assert!(std::mem::offset_of!(NativeBinaspectSnapshotV1, pose_age_us) == 2_480);
    assert!(std::mem::size_of::<NativeBinaspectSnapshotV2>() == 2_496);
    assert!(std::mem::offset_of!(NativeBinaspectSnapshotV2, band_ic_low_q15) == 2_488);
    assert!(std::mem::size_of::<NativeBinaspectIaccSnapshotV1>() == 32);
};

#[derive(Clone, Copy)]
struct TapMeta {
    mode: u32,
}

#[derive(Clone, Copy)]
struct TapSlot {
    data: [f32; BLOCK_SAMPLES],
    len: u16,
    meta: TapMeta,
}

struct Ring {
    slots: Box<[UnsafeCell<TapSlot>]>,
    write: AtomicUsize,
    read: AtomicUsize,
    dropped: AtomicU64,
}
unsafe impl Send for Ring {}
unsafe impl Sync for Ring {}

impl Ring {
    fn new() -> Self {
        let slot = TapSlot {
            data: [0.; BLOCK_SAMPLES],
            len: 0,
            meta: TapMeta { mode: 0 },
        };
        let slots = (0..SLOTS)
            .map(|_| UnsafeCell::new(slot))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            slots,
            write: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
        }
    }

    #[inline(never)]
    fn push(&self, data: &[f32], meta: TapMeta) {
        let write = self.write.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);
        if write.wrapping_sub(read) >= SLOTS {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let slot = unsafe { &mut *self.slots[write & (SLOTS - 1)].get() };
        slot.data[..data.len()].copy_from_slice(data);
        slot.len = data.len() as u16;
        slot.meta = meta;
        self.write.store(write.wrapping_add(1), Ordering::Release);
    }

    #[cfg(test)]
    fn has_space(&self) -> bool {
        let write = self.write.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);
        write.wrapping_sub(read) < SLOTS
    }

    fn pop(&self, data: &mut [f32; BLOCK_SAMPLES]) -> Option<(TapMeta, usize)> {
        let read = self.read.load(Ordering::Relaxed);
        let write = self.write.load(Ordering::Acquire);
        if read == write {
            return None;
        }
        let slot = unsafe { &*self.slots[read & (SLOTS - 1)].get() };
        let len = usize::from(slot.len);
        data[..len].copy_from_slice(&slot.data[..len]);
        let meta = slot.meta;
        self.read.store(read.wrapping_add(1), Ordering::Release);
        Some((meta, len))
    }
}

struct Shared {
    enabled: AtomicBool,
    stop: AtomicBool,
    ring: Ring,
    snapshots: Mutex<NativeBinaspectSnapshotV2>,
    iacc: Mutex<NativeBinaspectIaccSnapshotV1>,
    pose: nsp_binaural::Snapshot<8>,
    pose_timestamp_ns: AtomicU64,
    pose_valid: AtomicBool,
    wake: Condvar,
    wake_lock: Mutex<()>,
}

pub(super) struct Control {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Control {
    pub(super) fn new() -> Arc<Self> {
        let shared = Arc::new(Shared {
            enabled: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            ring: Ring::new(),
            snapshots: Mutex::new(NativeBinaspectSnapshotV2::default()),
            iacc: Mutex::new(NativeBinaspectIaccSnapshotV1::default()),
            pose: nsp_binaural::Snapshot::new(identity_words()),
            pose_timestamp_ns: AtomicU64::new(0),
            pose_valid: AtomicBool::new(true),
            wake: Condvar::new(),
            wake_lock: Mutex::new(()),
        });
        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("nsp-binaspect".into())
            .spawn(move || run_worker(worker_shared))
            .expect("binaspect worker thread");
        Arc::new(Self {
            shared,
            worker: Mutex::new(Some(worker)),
        })
    }

    pub(super) fn set_enabled(&self, enabled: bool) {
        self.shared.enabled.store(enabled, Ordering::Release);
        self.shared.wake.notify_one();
    }

    pub(super) fn set_pose(&self, pose: nsp_binaural::HeadPose) {
        let norm = pose.quat_xyzw.iter().map(|v| v * v).sum::<f32>().sqrt();
        let pos_valid = pose
            .pos_xyz_m
            .iter()
            .all(|v| v.is_finite() && v.abs() <= 1e6);
        let valid = norm.is_finite()
            && norm > f32::EPSILON
            && pose.quat_xyzw.iter().all(|v| v.is_finite())
            && pos_valid;
        let (quat, pos) = if valid {
            (normalize_quaternion(pose.quat_xyzw), pose.pos_xyz_m)
        } else {
            ([0., 0., 0., 1.], [0., 0., 0.])
        };
        let mut words = identity_words();
        for (dst, value) in words[..4].iter_mut().zip(quat) {
            *dst = u64::from(value.to_bits());
        }
        for (dst, value) in words[4..7].iter_mut().zip(pos) {
            *dst = u64::from(value.to_bits());
        }
        words[7] = pose.timestamp_ns;
        self.shared.pose_valid.store(valid, Ordering::Release);
        self.shared
            .pose_timestamp_ns
            .store(pose.timestamp_ns, Ordering::Release);
        let _ = self.shared.pose.publish(words);
    }

    #[inline(never)]
    pub(super) fn push(&self, data: &[f32], _seq: u64, mode: u32, _timestamp_ns: u64) {
        if !self.shared.enabled.load(Ordering::Acquire)
            || data.len() < 2
            || data.len() > BLOCK_SAMPLES
            || !data.len().is_multiple_of(2)
        {
            return;
        }
        self.shared.ring.push(data, TapMeta { mode });
    }

    #[cfg(test)]
    fn push_blocking(&self, interleaved: &[f32], seq: u64, mode: u32, pose_ts: u64) {
        while !self.shared.ring.has_space() {
            self.shared.wake.notify_one();
            std::thread::yield_now();
        }
        self.push(interleaved, seq, mode, pose_ts);
    }

    fn pose_state(&self) -> (u32, u64) {
        let timestamp_ns = self.shared.pose_timestamp_ns.load(Ordering::Acquire);
        let age = if timestamp_ns == 0 {
            0
        } else {
            super::binaural::pose_age_us(timestamp_ns, crate::packet::qpc_ns)
        };
        let valid = self.shared.pose_valid.load(Ordering::Acquire);
        let mut flags = 0;
        if valid {
            flags |= FLAG_POSE_VALID;
        }
        if !valid || age > 100_000 {
            flags |= FLAG_POSE_STALE;
        }
        (flags, age)
    }

    pub(super) fn snapshot(&self) -> NativeBinaspectSnapshotV1 {
        let v2 = self.snapshot_v2();
        NativeBinaspectSnapshotV1 {
            size: 2_488,
            version: 1,
            sequence: v2.sequence,
            mode: v2.mode,
            tap_point: v2.tap_point,
            flags: v2.flags & !FLAG_EXT_METRICS,
            valid_ratio_q16: v2.valid_ratio_q16,
            frames_analyzed: v2.frames_analyzed,
            dropped_blocks: v2.dropped_blocks,
            itd_hist: v2.itd_hist,
            ilr_hist: v2.ilr_hist,
            itd_spect_diff_q8: v2.itd_spect_diff_q8,
            direct_pose_quat_xyzw: v2.direct_pose_quat_xyzw,
            direct_pose_pos_xyz_m: v2.direct_pose_pos_xyz_m,
            reserved: v2.reserved,
            pose_age_us: v2.pose_age_us,
        }
    }

    pub(super) fn snapshot_v2(&self) -> NativeBinaspectSnapshotV2 {
        let mut snapshot = *self
            .shared
            .snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (pose_flags, age) = self.pose_state();
        snapshot.flags = (snapshot.flags & FLAG_EXT_METRICS) | pose_flags;
        snapshot.pose_age_us = age;
        let words = self.shared.pose.read().unwrap_or_else(identity_words);
        if self.shared.pose_valid.load(Ordering::Acquire) {
            snapshot.direct_pose_quat_xyzw =
                std::array::from_fn(|i| f32::from_bits(words[i] as u32));
            snapshot.direct_pose_pos_xyz_m =
                std::array::from_fn(|i| f32::from_bits(words[4 + i] as u32));
        } else {
            snapshot.direct_pose_quat_xyzw = [0., 0., 0., 1.];
            snapshot.direct_pose_pos_xyz_m = [0., 0., 0.];
        }
        snapshot
    }

    pub(super) fn iacc_snapshot(&self) -> NativeBinaspectIaccSnapshotV1 {
        *self.shared.iacc.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn identity_words() -> [u64; 8] {
    [0, 0, 0, u64::from(1.0_f32.to_bits()), 0, 0, 0, 0]
}
fn normalize_quaternion(mut quat: [f32; 4]) -> [f32; 4] {
    let norm = quat.iter().map(|v| v * v).sum::<f32>().sqrt();
    if !norm.is_finite() || norm <= f32::EPSILON {
        return [0., 0., 0., 1.];
    }
    for v in &mut quat {
        *v /= norm;
    }
    quat
}

struct StereoRing {
    left: [f32; RING_CAP],
    right: [f32; RING_CAP],
    read_pos: usize,
    buffered: usize,
}

impl StereoRing {
    fn new() -> Self {
        Self {
            left: [0.0_f32; RING_CAP],
            right: [0.0_f32; RING_CAP],
            read_pos: 0,
            buffered: 0,
        }
    }

    fn push_interleaved(&mut self, interleaved: &[f32]) -> usize {
        let pairs = interleaved.as_chunks::<2>().0;
        let frames = pairs.len();
        if frames >= RING_CAP {
            let tail = &pairs[frames - RING_CAP..];
            self.read_pos = 0;
            for ((dst_l, dst_r), &[l, r]) in
                self.left.iter_mut().zip(self.right.iter_mut()).zip(tail)
            {
                *dst_l = l;
                *dst_r = r;
            }
            self.buffered = RING_CAP;
            return frames;
        }
        if self.buffered + frames > RING_CAP {
            let keep = RING_CAP - frames;
            let drop = self.buffered - keep;
            self.read_pos = (self.read_pos + drop) & RING_MASK;
            self.buffered = keep;
        }
        let write_start = (self.read_pos + self.buffered) & RING_MASK;
        let first = (RING_CAP - write_start).min(frames);
        for ((dst_l, dst_r), &[l, r]) in self.left[write_start..write_start + first]
            .iter_mut()
            .zip(self.right[write_start..write_start + first].iter_mut())
            .zip(&pairs[..first])
        {
            *dst_l = l;
            *dst_r = r;
        }
        if first < frames {
            let rem = frames - first;
            for ((dst_l, dst_r), &[l, r]) in self.left[..rem]
                .iter_mut()
                .zip(self.right[..rem].iter_mut())
                .zip(&pairs[first..])
            {
                *dst_l = l;
                *dst_r = r;
            }
        }
        self.buffered += frames;
        frames
    }

    #[inline]
    fn advance_hop(&mut self) {
        self.read_pos = (self.read_pos + HOP_SIZE) & RING_MASK;
        self.buffered -= HOP_SIZE;
    }

    fn analysis_window<'a>(
        &'a self,
        scratch_left: &'a mut [f32],
        scratch_right: &'a mut [f32],
    ) -> (&'a [f32], &'a [f32]) {
        let read_pos = self.read_pos;
        let first = (RING_CAP - read_pos).min(ANALYSIS_SIZE);
        if first == ANALYSIS_SIZE {
            (
                &self.left[read_pos..read_pos + ANALYSIS_SIZE],
                &self.right[read_pos..read_pos + ANALYSIS_SIZE],
            )
        } else {
            let rem = ANALYSIS_SIZE - first;
            scratch_left[..first].copy_from_slice(&self.left[read_pos..read_pos + first]);
            scratch_left[first..ANALYSIS_SIZE].copy_from_slice(&self.left[..rem]);
            scratch_right[..first].copy_from_slice(&self.right[read_pos..read_pos + first]);
            scratch_right[first..ANALYSIS_SIZE].copy_from_slice(&self.right[..rem]);
            (
                &scratch_left[..ANALYSIS_SIZE],
                &scratch_right[..ANALYSIS_SIZE],
            )
        }
    }
}

#[inline]
fn unpack_stereo_bin(z_k: Complex<f32>, z_nk: Complex<f32>) -> (Complex<f32>, Complex<f32>) {
    let left = Complex::new(0.5 * (z_k.re + z_nk.re), 0.5 * (z_k.im - z_nk.im));
    let right = Complex::new(0.5 * (z_k.im + z_nk.im), 0.5 * (z_nk.re - z_k.re));
    (left, right)
}

#[derive(Default)]
struct WindowAccum {
    joint_energy: f64,
    xy: f64,
    xx: f64,
    yy: f64,
}

#[inline]
fn window_and_accumulate_slice(
    left: &[f32],
    right: &[f32],
    hann: &[f32],
    buf: &mut [Complex<f32>],
    acc: &mut WindowAccum,
) {
    let mut je = acc.joint_energy;
    let mut s_xy = acc.xy;
    let mut s_xx = acc.xx;
    let mut s_yy = acc.yy;
    for (((&l_raw, &r_raw), &h), dst) in left.iter().zip(right).zip(hann).zip(buf.iter_mut()) {
        let l = f64::from(l_raw);
        let r = f64::from(r_raw);
        let h64 = f64::from(h);
        let lw = l * h64;
        let rw = r * h64;
        je += l * l + r * r;
        s_xy += lw * rw;
        s_xx += lw * lw;
        s_yy += rw * rw;
        *dst = Complex::new(l_raw * h, r_raw * h);
    }
    acc.joint_energy = je;
    acc.xy = s_xy;
    acc.xx = s_xx;
    acc.yy = s_yy;
}

struct HopMetrics {
    low_ic: f64,
    high_ic: f64,
    entropy: f64,
    zero_lag_ic: f64,
}

fn analyze_hop(
    ring: &StereoRing,
    hann: &[f32],
    fft: &dyn rustfft::Fft<f32>,
    buf: &mut [Complex<f32>],
    scratch: &mut [Complex<f32>],
    itd_acc: &mut [f64; 400],
    ilr_acc: &mut [f64; 400],
) -> Option<HopMetrics> {
    let mut acc = WindowAccum::default();
    let read_pos = ring.read_pos;
    let first = (RING_CAP - read_pos).min(ANALYSIS_SIZE);
    window_and_accumulate_slice(
        &ring.left[read_pos..read_pos + first],
        &ring.right[read_pos..read_pos + first],
        &hann[..first],
        &mut buf[..first],
        &mut acc,
    );
    if first < ANALYSIS_SIZE {
        let rem = ANALYSIS_SIZE - first;
        window_and_accumulate_slice(
            &ring.left[..rem],
            &ring.right[..rem],
            &hann[first..],
            &mut buf[first..],
            &mut acc,
        );
    }
    let rms = (acc.joint_energy / (2.0 * ANALYSIS_SIZE as f64)).sqrt();
    if rms >= RMS_GATE {
        fft.process_with_scratch(buf, scratch);
        let mut low_cross = 0.0_f64;
        let mut low_l = 0.0_f64;
        let mut low_r = 0.0_f64;
        let mut high_cross = 0.0_f64;
        let mut high_l = 0.0_f64;
        let mut high_r = 0.0_f64;
        let mut entropy_power = 0.0_f64;
        let mut entropy_log = 0.0_f64;
        for k in 1..=ANALYSIS_SIZE / 2 {
            let (l, r) = unpack_stereo_bin(buf[k], buf[ANALYSIS_SIZE - k]);
            let lp = f64::from(l.norm_sqr());
            let rp = f64::from(r.norm_sqr());
            let power = lp + rp;
            if power > 0.0 {
                entropy_power += power;
                entropy_log += power * power.ln();
            }
            if (4..=53).contains(&k) {
                let c = l * r.conj();
                let mag = f64::from(c.norm());
                let freq = k as f64 * 48_000.0 / ANALYSIS_SIZE as f64;
                let phase = f64::from(c.arg());
                let delay_us = phase / (std::f64::consts::TAU * freq) * 1_000_000.0;
                let bin = (((delay_us.clamp(-880.0, 880.0) + 880.0) / 1_760.0) * 399.0)
                    .round()
                    .clamp(0.0, 399.0) as usize;
                itd_acc[bin] += mag;
                low_cross += c.re as f64;
                low_l += lp;
                low_r += rp;
            }
            if (145..=393).contains(&k) {
                let c = l * r.conj();
                high_cross += c.re as f64;
                high_l += lp;
                high_r += rp;
                let ml = f64::from(l.norm());
                let mr = f64::from(r.norm());
                let ratio = (ml - mr) / (ml + mr + 1e-12);
                let bin = (((ratio.clamp(-1.0, 1.0).powi(3) + 1.0) * 0.5) * 399.0)
                    .round()
                    .clamp(0.0, 399.0) as usize;
                ilr_acc[bin] += power;
            }
        }
        let low_den = (low_l * low_r + 1e-24).sqrt();
        let high_den = (high_l * high_r + 1e-24).sqrt();
        let low_ic = (low_cross / low_den).clamp(-1.0, 1.0);
        let high_ic = (high_cross / high_den).clamp(-1.0, 1.0);
        let entropy = if entropy_power > 0.0 {
            let h = (entropy_power.ln() - entropy_log / entropy_power).max(0.0);
            (h / ((ANALYSIS_SIZE / 2) as f64).ln()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let zero_lag_ic = (acc.xy / (acc.xx * acc.yy + 1e-24).sqrt()).clamp(-1.0, 1.0);
        Some(HopMetrics {
            low_ic,
            high_ic,
            entropy,
            zero_lag_ic,
        })
    } else {
        None
    }
}

fn run_worker(shared: Arc<Shared>) {
    let mut slot = [0.0_f32; BLOCK_SAMPLES];
    let mut stereo = StereoRing::new();
    let mut total_frames_pushed = 0u64;
    let mut ring_head_frame = 0u64;
    let mut next_pub_end = ANALYSIS_FRAMES as u64;
    // The first publication waits for 4,800 frames so window 1 completes one
    // initial 4,096-sample STFT hop. Steady 100 ms windows average 4.69 hops
    // each, with four or five complete hops per window.
    let mut total_hops = 0u64;
    let mut valid_hops = 0u64;
    let mut hops_in_window = 0u64;
    let mut itd_acc = [0.0_f64; 400];
    let mut ilr_acc = [0.0_f64; 400];
    let mut low_ic_sum = 0.0_f64;
    let mut high_ic_sum = 0.0_f64;
    let mut entropy_sum = 0.0_f64;
    let mut zero_lag_sum = 0.0_f64;
    let mut iacc_sum = 0.0_f64;
    let mut iacc_lag_sum = 0.0_f64;
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(ANALYSIS_SIZE);
    let scratch_len = fft.get_inplace_scratch_len();
    let mut scratch = vec![Complex::new(0.0_f32, 0.0); fft.get_inplace_scratch_len()];
    if scratch.len() < scratch_len {
        scratch.resize(scratch_len, Complex::new(0.0, 0.0));
    }
    let hann: Vec<f32> = (0..ANALYSIS_SIZE)
        .map(|i| {
            let phase = std::f64::consts::TAU * i as f64 / (ANALYSIS_SIZE - 1) as f64;
            (0.5 - 0.5 * phase.cos()) as f32
        })
        .collect();
    let mut buf = vec![Complex::new(0.0_f32, 0.0); ANALYSIS_SIZE];
    let mut iacc_left = vec![0.0_f32; ANALYSIS_SIZE];
    let mut iacc_right = vec![0.0_f32; ANALYSIS_SIZE];
    let mut iacc_workspace =
        nsp_binaural::metrics::IaccWorkspace::with_capacity(ANALYSIS_SIZE, ANALYSIS_SIZE / 4);
    let mut snapshot = NativeBinaspectSnapshotV2::default();
    macro_rules! publish_window {
        () => {{
            let itd_total: f64 = itd_acc.iter().sum();
            let ilr_total: f64 = ilr_acc.iter().sum();
            if valid_hops == 0 {
                snapshot.itd_hist = [0; 400];
                snapshot.ilr_hist = [0; 400];
                snapshot.itd_spect_diff_q8 = [0; 400];
                snapshot.band_ic_low_q15 = 0;
                snapshot.band_ic_high_q15 = 0;
                snapshot.spectral_entropy_q16 = 0;
                snapshot.zero_lag_ic_q15 = 0;
            } else {
                for i in 0..400 {
                    let itd_pdf = if itd_total > 0.0 {
                        itd_acc[i] / itd_total
                    } else {
                        0.0
                    };
                    let ilr_pdf = if ilr_total > 0.0 {
                        ilr_acc[i] / ilr_total
                    } else {
                        0.0
                    };
                    snapshot.itd_hist[i] = (itd_pdf * 65_535.0).round() as u16;
                    snapshot.ilr_hist[i] = (ilr_pdf * 65_535.0).round() as u16;
                    snapshot.itd_spect_diff_q8[i] = ((itd_pdf - ilr_pdf) * 100.0 * 256.0)
                        .round()
                        .clamp(-32768.0, 32767.0)
                        as i16;
                }
                let n = valid_hops as f64;
                snapshot.band_ic_low_q15 =
                    (low_ic_sum / n * 32_767.0).round().clamp(-32767.0, 32767.0) as i16;
                snapshot.band_ic_high_q15 = (high_ic_sum / n * 32_767.0)
                    .round()
                    .clamp(-32767.0, 32767.0) as i16;
                snapshot.spectral_entropy_q16 =
                    (entropy_sum / n * 65_535.0).round().clamp(0.0, 65_535.0) as u16;
                snapshot.zero_lag_ic_q15 = (zero_lag_sum / n * 32_767.0)
                    .round()
                    .clamp(-32767.0, 32767.0) as i16;
                let mut iacc = NativeBinaspectIaccSnapshotV1::default();
                iacc.size = std::mem::size_of::<NativeBinaspectIaccSnapshotV1>() as u32;
                iacc.sequence = snapshot.sequence.saturating_add(1).max(1);
                iacc.iacc_q15 = (iacc_sum / n * 32_767.0).round().clamp(-32767.0, 32767.0) as i16;
                iacc.iacc_lag_us = (iacc_lag_sum / n * 1_000_000.0 / 48_000.0)
                    .round()
                    .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
                iacc.valid_hops = valid_hops.min(u32::MAX as u64) as u32;
                *shared.iacc.lock().unwrap_or_else(|e| e.into_inner()) = iacc;
            }
            if valid_hops == 0 {
                let mut iacc = NativeBinaspectIaccSnapshotV1::default();
                iacc.sequence = snapshot.sequence.saturating_add(1).max(1);
                *shared.iacc.lock().unwrap_or_else(|e| e.into_inner()) = iacc;
            }
            snapshot.sequence = snapshot.sequence.saturating_add(1).max(1);
            snapshot.valid_ratio_q16 =
                ((valid_hops as f64 / total_hops.max(1) as f64) * 65_535.0).round() as u32;
            snapshot.flags = FLAG_EXT_METRICS;
            *shared.snapshots.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
            itd_acc = [0.0; 400];
            ilr_acc = [0.0; 400];
            total_hops = 0;
            valid_hops = 0;
            hops_in_window = 0;
            low_ic_sum = 0.0;
            high_ic_sum = 0.0;
            entropy_sum = 0.0;
            zero_lag_sum = 0.0;
            iacc_sum = 0.0;
            iacc_lag_sum = 0.0;
        }};
    }

    while !shared.stop.load(Ordering::Acquire) {
        if !shared.enabled.load(Ordering::Acquire) {
            let guard = shared.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = shared.wake.wait_timeout(guard, Duration::from_millis(100));
            continue;
        }
        let Some((meta, len)) = shared.ring.pop(&mut slot) else {
            let guard = shared.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = shared.wake.wait_timeout(guard, Duration::from_millis(10));
            continue;
        };
        let frames = stereo.push_interleaved(&slot[..len]);
        total_frames_pushed = total_frames_pushed.saturating_add(frames as u64);
        snapshot.mode = meta.mode;
        snapshot.frames_analyzed = total_frames_pushed;
        snapshot.dropped_blocks = shared.ring.dropped.load(Ordering::Relaxed);

        while stereo.buffered >= ANALYSIS_SIZE {
            let hop_end = ring_head_frame.saturating_add(ANALYSIS_SIZE as u64);
            while hop_end > next_pub_end
                && total_frames_pushed >= next_pub_end
                && hops_in_window > 0
            {
                publish_window!();
                next_pub_end = next_pub_end.saturating_add(ANALYSIS_FRAMES as u64);
            }
            total_hops = total_hops.saturating_add(1);
            if let Some(metrics) = analyze_hop(
                &stereo,
                &hann,
                fft.as_ref(),
                &mut buf,
                &mut scratch,
                &mut itd_acc,
                &mut ilr_acc,
            ) {
                valid_hops = valid_hops.saturating_add(1);
                low_ic_sum += metrics.low_ic;
                high_ic_sum += metrics.high_ic;
                entropy_sum += metrics.entropy;
                zero_lag_sum += metrics.zero_lag_ic;
                let (iacc_l, iacc_r) = stereo.analysis_window(&mut iacc_left, &mut iacc_right);
                let iacc = iacc_workspace.compute_channels(iacc_l, iacc_r, ANALYSIS_SIZE / 4);
                iacc_sum += f64::from(iacc.value);
                iacc_lag_sum += f64::from(iacc.lag_frames);
            }
            stereo.advance_hop();

            hops_in_window = hops_in_window.saturating_add(1);
            ring_head_frame = ring_head_frame.saturating_add(HOP_SIZE as u64);
            if hop_end == next_pub_end && total_frames_pushed >= next_pub_end && hops_in_window > 0
            {
                publish_window!();
                next_pub_end = next_pub_end.saturating_add(ANALYSIS_FRAMES as u64);
            }
        }
        if total_frames_pushed >= next_pub_end
            && hops_in_window > 0
            && ring_head_frame.saturating_add(ANALYSIS_SIZE as u64) > next_pub_end
        {
            publish_window!();
            next_pub_end = next_pub_end.saturating_add(ANALYSIS_FRAMES as u64);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_binaspect_read_v2(
    p: *mut std::ffi::c_void,
    out: *mut NativeBinaspectSnapshotV2,
) -> i32 {
    std::panic::catch_unwind(|| {
        if p.is_null()
            || !p.cast::<super::Pipeline>().is_aligned()
            || out.is_null()
            || !out.is_aligned()
        {
            return -1;
        }
        let pipeline = unsafe { p.cast::<super::Pipeline>().as_ref() };
        let Some(pipeline) = pipeline else {
            return -1;
        };
        let Some(live) = pipeline.live_binaural.as_ref() else {
            return -1;
        };
        if !live.binaspect_enabled.load(Ordering::Acquire) {
            return 1;
        }
        unsafe {
            out.write(live.binaspect.snapshot_v2());
        }
        0
    })
    .unwrap_or(-1000)
}

/// Read the compact true-lag IACC side channel. This is independent of the
/// frozen histogram snapshots and is produced only by the Binaspect worker.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_binaspect_iacc_read_v1(
    p: *mut std::ffi::c_void,
    out: *mut NativeBinaspectIaccSnapshotV1,
) -> i32 {
    std::panic::catch_unwind(|| {
        if p.is_null()
            || !p.cast::<super::Pipeline>().is_aligned()
            || out.is_null()
            || !out.is_aligned()
        {
            return -1;
        }
        let pipeline = unsafe { p.cast::<super::Pipeline>().as_ref() };
        let Some(pipeline) = pipeline else {
            return -1;
        };
        let Some(live) = pipeline.live_binaural.as_ref() else {
            return -1;
        };
        if !live.binaspect_enabled.load(Ordering::Acquire) {
            return 1;
        }
        unsafe { out.write(live.binaspect.iacc_snapshot()) };
        0
    })
    .unwrap_or(-1000)
}

impl Drop for Control {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.wake.notify_one();
        if let Some(worker) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise_sample(index: usize, seed: u64) -> f32 {
        let mut x = (index as u64)
            .wrapping_add(seed)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^= x >> 31;
        ((x >> 40) as f32 / ((1u32 << 23) as f32)) - 1.0
    }

    fn feed_chunks(control: &Control, total_frames: usize, chunk_frames: usize, delay: i32) {
        let mut frame = 0usize;
        while frame < total_frames {
            let count = chunk_frames.min(total_frames - frame);
            let mut data = Vec::with_capacity(count * 2);
            for i in 0..count {
                let n = frame + i;
                let left_source = if delay < 0 {
                    n.saturating_sub((-delay) as usize)
                } else {
                    n
                };
                let right_source = if delay > 0 {
                    n.saturating_sub(delay as usize)
                } else {
                    n
                };
                let left = noise_sample(left_source, 0x1234_5678);
                let right = noise_sample(right_source, 0x1234_5678);
                data.extend([left, right]);
            }
            control.push_blocking(&data, 0, 0, 0);
            frame += count;
        }
    }

    fn feed_uncorrelated(control: &Control, total_frames: usize, chunk_frames: usize) {
        let mut frame = 0usize;
        while frame < total_frames {
            let count = chunk_frames.min(total_frames - frame);
            let mut data = Vec::with_capacity(count * 2);
            for i in 0..count {
                let n = frame + i;
                let left = noise_sample(n, 0x1234_5678);
                let right = noise_sample(n, 0x9abc_def0);
                data.extend([left, right]);
            }
            control.push_blocking(&data, 0, 0, 0);
            frame += count;
        }
    }

    fn feed_samples(control: &Control, samples: &[(f32, f32)], chunk_frames: usize) {
        for chunk in samples.chunks(chunk_frames) {
            let mut data = Vec::with_capacity(chunk.len() * 2);
            for &(left, right) in chunk {
                data.extend([left, right]);
            }
            control.push_blocking(&data, 0, 0, 0);
        }
    }

    fn wait_for_sequence(control: &Control, sequence: u64) -> NativeBinaspectSnapshotV2 {
        for _ in 0..300 {
            let snapshot = control.snapshot_v2();
            if snapshot.sequence >= sequence {
                return snapshot;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        control.snapshot_v2()
    }

    fn peak_bin(hist: &[u16; 400]) -> usize {
        hist.iter()
            .enumerate()
            .max_by_key(|(_, value)| *value)
            .map(|(index, _)| index)
            .unwrap_or(0)
    }

    #[test]
    fn snapshot_layout_and_identity_are_stable() {
        assert_eq!(std::mem::size_of::<NativeBinaspectSnapshotV1>(), 2488);
        assert_eq!(std::mem::size_of::<NativeBinaspectSnapshotV2>(), 2496);
        assert_eq!(
            NativeBinaspectSnapshotV2::default().direct_pose_quat_xyzw,
            [0., 0., 0., 1.]
        );
    }
    #[test]
    fn ring_drops_when_full_without_blocking() {
        let ring = Ring::new();
        let block = [1.0_f32; BLOCK_SAMPLES];
        let meta = TapMeta { mode: 1 };
        for _ in 0..SLOTS {
            ring.push(&block, meta);
        }
        ring.push(&block, meta);
        assert_eq!(ring.dropped.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn accepts_short_stereo_chunks() {
        let ring = Ring::new();
        let meta = TapMeta { mode: 0 };
        ring.push(&[0.; 2], meta);
        let mut out = [0.; BLOCK_SAMPLES];
        assert_eq!(ring.pop(&mut out).map(|(_, n)| n), Some(2));
    }
    #[test]
    fn quaternion_invalid_falls_back_to_identity() {
        assert_eq!(normalize_quaternion([0.; 4]), [0., 0., 0., 1.]);
    }

    #[test]
    fn broadband_delay_peak_is_within_one_bin() {
        let control = Control::new();
        control.set_enabled(true);
        feed_chunks(&control, 9600, 480, 14);
        let snapshot = wait_for_sequence(&control, 1);
        let delay_us = (peak_bin(&snapshot.itd_hist) as f64 / 399.0) * 1_760.0 - 880.0;
        assert!((delay_us - (14.0 * 1_000_000.0 / 48_000.0)).abs() <= 4.5);
        assert!(snapshot.itd_spect_diff_q8.iter().any(|value| *value != 0));
        let inverse = Control::new();
        inverse.set_enabled(true);
        feed_chunks(&inverse, 9600, 480, -14);
        let inverse_snapshot = wait_for_sequence(&inverse, 1);
        let inverse_delay = (peak_bin(&inverse_snapshot.itd_hist) as f64 / 399.0) * 1_760.0 - 880.0;
        assert!((inverse_delay + (14.0 * 1_000_000.0 / 48_000.0)).abs() <= 4.5);
    }

    #[test]
    fn swapping_channels_mirrors_both_histograms() {
        let samples = (0..9600usize)
            .map(|frame| {
                let left = (((frame.wrapping_mul(17) + 13) % 997) as f32 / 498.5) - 1.0;
                let delayed = frame.saturating_sub(14);
                let right_source = (((delayed.wrapping_mul(17) + 13) % 997) as f32 / 498.5) - 1.0;
                (left, 0.7 * right_source)
            })
            .collect::<Vec<_>>();
        let first = Control::new();
        first.set_enabled(true);
        feed_samples(&first, &samples, 480);
        let a = wait_for_sequence(&first, 1);
        let second = Control::new();
        second.set_enabled(true);
        let swapped = samples
            .iter()
            .map(|&(left, right)| (right, left))
            .collect::<Vec<_>>();
        feed_samples(&second, &swapped, 480);
        let b = wait_for_sequence(&second, 1);
        for index in 0..400 {
            assert_eq!(a.itd_hist[index], b.itd_hist[399 - index]);
            assert_eq!(a.ilr_hist[index], b.ilr_hist[399 - index]);
        }
    }

    #[test]
    fn gated_hops_roll_over_and_reset_metrics() {
        let control = Control::new();
        control.set_enabled(true);
        let silent = vec![0.001_f32; 960];
        for _ in 0..10 {
            control.push_blocking(&silent, 0, 0, 0);
        }
        let snapshot = wait_for_sequence(&control, 1);
        assert_eq!(snapshot.valid_ratio_q16, 0);
        assert_eq!(snapshot.band_ic_low_q15, 0);
        assert_eq!(snapshot.spectral_entropy_q16, 0);
        assert_eq!(snapshot.frames_analyzed, 4800);
    }

    #[test]
    fn publication_waits_for_complete_analysis_window() {
        let control = Control::new();
        control.set_enabled(true);
        feed_chunks(&control, 3840, 480, 0);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(control.snapshot_v2().sequence, 0);
        feed_chunks(&control, 960, 480, 0);
        assert_eq!(wait_for_sequence(&control, 1).sequence, 1);
    }

    #[test]
    fn chunk_sizes_produce_identical_publication() {
        let first = Control::new();
        first.set_enabled(true);
        feed_chunks(&first, 9600, 120, 0);
        let a = wait_for_sequence(&first, 2);
        let second = Control::new();
        second.set_enabled(true);
        feed_chunks(&second, 9600, 480, 0);
        let b = wait_for_sequence(&second, 2);
        assert!(a.dropped_blocks == 0 && b.dropped_blocks == 0);
        assert!(a.sequence >= 2 && b.sequence >= 2);
        assert_eq!(a.itd_hist, b.itd_hist);
        assert_eq!(a.ilr_hist, b.ilr_hist);
        assert_eq!(a.itd_spect_diff_q8, b.itd_spect_diff_q8);
        assert_eq!(a.band_ic_low_q15, b.band_ic_low_q15);
        assert_eq!(a.band_ic_high_q15, b.band_ic_high_q15);
        assert_eq!(a.spectral_entropy_q16, b.spectral_entropy_q16);
        assert_eq!(a.zero_lag_ic_q15, b.zero_lag_ic_q15);
    }

    #[test]
    fn coherence_and_entropy_distinguish_correlated_noise_and_tone() {
        let control = Control::new();
        control.set_enabled(true);
        feed_chunks(&control, 4800, 480, 0);
        let correlated = wait_for_sequence(&control, 1);
        assert!(correlated.band_ic_low_q15 > 29_000);
        assert!(correlated.band_ic_high_q15 > 29_000);
        assert!(correlated.zero_lag_ic_q15 > 29_000);
        assert!(correlated.spectral_entropy_q16 > 45_000);
        let uncorrelated_control = Control::new();
        uncorrelated_control.set_enabled(true);
        feed_uncorrelated(&uncorrelated_control, 4800, 480);
        let uncorrelated = wait_for_sequence(&uncorrelated_control, 1);
        assert!(uncorrelated.zero_lag_ic_q15.abs() < 8_000);
        let tone_control = Control::new();
        tone_control.set_enabled(true);
        let mut tone = Vec::with_capacity(480 * 2);
        for frame in 0..480 {
            let value = (std::f64::consts::TAU * 1_000.0 * frame as f64 / 48_000.0).sin() as f32;
            tone.extend([value, value]);
        }
        for _ in 0..10 {
            tone_control.push_blocking(&tone, 0, 0, 0);
        }
        let tone_snapshot = wait_for_sequence(&tone_control, 1);
        assert!(tone_snapshot.spectral_entropy_q16 < 18_000);
    }

    #[test]
    fn background_iacc_reports_true_lag_alongside_legacy_zero_lag_metric() {
        let control = Control::new();
        control.set_enabled(true);
        feed_chunks(&control, 4_800, 480, 14);
        let snapshot = wait_for_sequence(&control, 1);
        let iacc = control.iacc_snapshot();
        assert_eq!(iacc.sequence, snapshot.sequence);
        assert!(iacc.iacc_q15 > 29_000);
        assert!((iacc.iacc_lag_us - 292).abs() <= 22);
        // The legacy value is deliberately zero-lag and therefore differs for
        // this delayed pair. Consumers can migrate to the side channel without
        // changing the frozen v2 histogram payload.
        assert!(snapshot.zero_lag_ic_q15 < iacc.iacc_q15);
    }

    #[test]
    fn invalid_pose_is_neutral_and_stale() {
        let control = Control::new();
        control.set_pose(nsp_binaural::HeadPose {
            quat_xyzw: [0.0, 0.0, 0.0, 1.0],
            pos_xyz_m: [f32::NAN, 0.0, 0.0],
            timestamp_ns: 1,
            flags: 0,
        });
        let snapshot = control.snapshot_v2();
        assert_eq!(snapshot.direct_pose_quat_xyzw, [0., 0., 0., 1.]);
        assert_eq!(snapshot.direct_pose_pos_xyz_m, [0., 0., 0.]);
        assert_eq!(snapshot.flags & FLAG_POSE_VALID, 0);
        assert_ne!(snapshot.flags & FLAG_POSE_STALE, 0);
    }

    #[test]
    fn v2_ffi_rejects_null_and_misaligned_pointers() {
        let mut output = NativeBinaspectSnapshotV2::default();
        let null_result =
            unsafe { nsp_pipeline_binaspect_read_v2(std::ptr::null_mut(), &mut output) };
        assert_eq!(null_result, -1);
        let misaligned_result = unsafe {
            nsp_pipeline_binaspect_read_v2(
                std::ptr::dangling_mut::<std::ffi::c_void>(),
                &mut output,
            )
        };
        assert_eq!(misaligned_result, -1);
        assert_eq!(output.size, 2496);
        assert_eq!(output.version, 2);
        assert_ne!(output.flags & FLAG_EXT_METRICS, 0);
    }

    #[test]
    fn packed_fft_fused_correlation_and_ring_match_dual_fft_within_1e6() {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(ANALYSIS_SIZE);
        let mut scratch = vec![Complex::new(0.0_f32, 0.0); fft.get_inplace_scratch_len()];
        let hann: Vec<f32> = (0..ANALYSIS_SIZE)
            .map(|i| {
                let phase = std::f64::consts::TAU * i as f64 / (ANALYSIS_SIZE - 1) as f64;
                (0.5 - 0.5 * phase.cos()) as f32
            })
            .collect();

        // Feed 16 hops worth of stereo audio so the 8,192-sample ring wraps multiple times.
        let total_frames = ANALYSIS_SIZE + HOP_SIZE * 15;
        let mut stereo = StereoRing::new();
        let mut ref_left = [0.0_f32; RING_CAP];
        let mut ref_right = [0.0_f32; RING_CAP];
        let mut ref_buffered = 0usize;

        let mut buf_packed = vec![Complex::new(0.0_f32, 0.0); ANALYSIS_SIZE];
        let mut buf_l = vec![Complex::new(0.0_f32, 0.0); ANALYSIS_SIZE];
        let mut buf_r = vec![Complex::new(0.0_f32, 0.0); ANALYSIS_SIZE];

        let mut packed_itd = [0.0_f64; 400];
        let mut packed_ilr = [0.0_f64; 400];
        let mut ref_itd = [0.0_f64; 400];
        let mut ref_ilr = [0.0_f64; 400];

        let mut max_bin_err = 0.0_f64;
        let mut max_metric_err = 0.0_f64;
        let mut hops_checked = 0usize;
        let mut iacc_scratch_l = vec![0.0_f32; ANALYSIS_SIZE];
        let mut iacc_scratch_r = vec![0.0_f32; ANALYSIS_SIZE];

        let mut frame = 0usize;
        while frame < total_frames {
            let chunk_frames = 480.min(total_frames - frame);
            let mut interleaved = Vec::with_capacity(chunk_frames * 2);
            for i in 0..chunk_frames {
                let n = frame + i;
                let l = 0.6 * noise_sample(n, 0x1234_5678)
                    + 0.3 * (std::f64::consts::TAU * 600.0 * n as f64 / 48_000.0).sin() as f32;
                let r = 0.5 * noise_sample(n.saturating_sub(11), 0x1234_5678)
                    + 0.25 * noise_sample(n, 0x9abc_def0)
                    + 0.2 * (std::f64::consts::TAU * 24_000.0 * n as f64 / 48_000.0).cos() as f32;
                interleaved.extend([l, r]);
            }
            frame += chunk_frames;

            stereo.push_interleaved(&interleaved);
            if ref_buffered + chunk_frames > ref_left.len() {
                let keep = ref_left.len().saturating_sub(chunk_frames);
                ref_left.copy_within(ref_buffered.saturating_sub(keep)..ref_buffered, 0);
                ref_right.copy_within(ref_buffered.saturating_sub(keep)..ref_buffered, 0);
                ref_buffered = keep;
            }
            for (i, &[l, r]) in interleaved.as_chunks::<2>().0.iter().enumerate() {
                ref_left[ref_buffered + i] = l;
                ref_right[ref_buffered + i] = r;
            }
            ref_buffered += chunk_frames;
            assert_eq!(stereo.buffered, ref_buffered);

            while stereo.buffered >= ANALYSIS_SIZE {
                let (win_l, win_r) =
                    stereo.analysis_window(&mut iacc_scratch_l, &mut iacc_scratch_r);
                assert_eq!(win_l, &ref_left[..ANALYSIS_SIZE]);
                assert_eq!(win_r, &ref_right[..ANALYSIS_SIZE]);

                let packed_metrics = analyze_hop(
                    &stereo,
                    &hann,
                    fft.as_ref(),
                    &mut buf_packed,
                    &mut scratch,
                    &mut packed_itd,
                    &mut packed_ilr,
                )
                .expect("test signal exceeds RMS gate");

                let mut joint_energy = 0.0_f64;
                for i in 0..ANALYSIS_SIZE {
                    let l = f64::from(ref_left[i]);
                    let r = f64::from(ref_right[i]);
                    joint_energy += l * l + r * r;
                    buf_l[i] = Complex::new(ref_left[i] * hann[i], 0.0);
                    buf_r[i] = Complex::new(ref_right[i] * hann[i], 0.0);
                }
                let rms = (joint_energy / (2.0 * ANALYSIS_SIZE as f64)).sqrt();
                assert!(rms >= RMS_GATE);
                fft.process_with_scratch(&mut buf_l, &mut scratch);
                fft.process_with_scratch(&mut buf_r, &mut scratch);

                let mut low_cross = 0.0_f64;
                let mut low_l = 0.0_f64;
                let mut low_r = 0.0_f64;
                let mut high_cross = 0.0_f64;
                let mut high_l = 0.0_f64;
                let mut high_r = 0.0_f64;
                let mut entropy_power = 0.0_f64;
                let mut entropy_log = 0.0_f64;
                for k in 1..=ANALYSIS_SIZE / 2 {
                    let (pl, pr) = unpack_stereo_bin(buf_packed[k], buf_packed[ANALYSIS_SIZE - k]);
                    let l = buf_l[k];
                    let r = buf_r[k];
                    let bin_err = f64::from((pl - l).norm()).max(f64::from((pr - r).norm()));
                    max_bin_err = max_bin_err.max(bin_err);
                    if k == ANALYSIS_SIZE / 2 {
                        assert_eq!(pl.im, 0.0);
                        assert_eq!(pr.im, 0.0);
                    }
                    let lp = f64::from(l.norm_sqr());
                    let rp = f64::from(r.norm_sqr());
                    let power = lp + rp;
                    if power > 0.0 {
                        entropy_power += power;
                        entropy_log += power * power.ln();
                    }
                    if (4..=53).contains(&k) {
                        let c = l * r.conj();
                        let mag = f64::from(c.norm());
                        let freq = k as f64 * 48_000.0 / ANALYSIS_SIZE as f64;
                        let phase = f64::from(c.arg());
                        let delay_us = phase / (std::f64::consts::TAU * freq) * 1_000_000.0;
                        let bin = (((delay_us.clamp(-880.0, 880.0) + 880.0) / 1_760.0) * 399.0)
                            .round()
                            .clamp(0.0, 399.0) as usize;
                        ref_itd[bin] += mag;
                        low_cross += c.re as f64;
                        low_l += lp;
                        low_r += rp;
                    }
                    if (145..=393).contains(&k) {
                        let c = l * r.conj();
                        high_cross += c.re as f64;
                        high_l += lp;
                        high_r += rp;
                        let ml = f64::from(l.norm());
                        let mr = f64::from(r.norm());
                        let ratio = (ml - mr) / (ml + mr + 1e-12);
                        let bin = (((ratio.clamp(-1.0, 1.0).powi(3) + 1.0) * 0.5) * 399.0)
                            .round()
                            .clamp(0.0, 399.0) as usize;
                        ref_ilr[bin] += power;
                    }
                }
                let ref_low_ic = (low_cross / (low_l * low_r + 1e-24).sqrt()).clamp(-1.0, 1.0);
                let ref_high_ic = (high_cross / (high_l * high_r + 1e-24).sqrt()).clamp(-1.0, 1.0);
                let ref_entropy = {
                    let h = (entropy_power.ln() - entropy_log / entropy_power).max(0.0);
                    (h / ((ANALYSIS_SIZE / 2) as f64).ln()).clamp(0.0, 1.0)
                };
                let mut xy = 0.0_f64;
                let mut xx = 0.0_f64;
                let mut yy = 0.0_f64;
                for i in 0..ANALYSIS_SIZE {
                    let l = f64::from(ref_left[i]) * f64::from(hann[i]);
                    let r = f64::from(ref_right[i]) * f64::from(hann[i]);
                    xy += l * r;
                    xx += l * l;
                    yy += r * r;
                }
                let ref_zero_lag = (xy / (xx * yy + 1e-24).sqrt()).clamp(-1.0, 1.0);

                max_metric_err = max_metric_err
                    .max((packed_metrics.low_ic - ref_low_ic).abs())
                    .max((packed_metrics.high_ic - ref_high_ic).abs())
                    .max((packed_metrics.entropy - ref_entropy).abs())
                    .max((packed_metrics.zero_lag_ic - ref_zero_lag).abs());

                stereo.advance_hop();
                ref_left.copy_within(HOP_SIZE..ref_buffered, 0);
                ref_right.copy_within(HOP_SIZE..ref_buffered, 0);
                ref_buffered -= HOP_SIZE;
                hops_checked += 1;
            }
        }

        assert!(hops_checked >= 15);
        assert!(
            max_metric_err < 1e-6,
            "metric parity drift {max_metric_err} exceeded 1e-6"
        );
        // Scale bin tolerance by ANALYSIS_SIZE * f32::EPSILON (~5e-4) while keeping normalized PDFs within 1e-6.
        assert!(
            max_bin_err < 1e-3,
            "unpacked FFT bin drift {max_bin_err} exceeded 1e-3"
        );
        let packed_itd_sum: f64 = packed_itd.iter().sum();
        let ref_itd_sum: f64 = ref_itd.iter().sum();
        let packed_ilr_sum: f64 = packed_ilr.iter().sum();
        let ref_ilr_sum: f64 = ref_ilr.iter().sum();
        for i in 0..400 {
            let itd_diff = (packed_itd[i] / packed_itd_sum - ref_itd[i] / ref_itd_sum).abs();
            let ilr_diff = (packed_ilr[i] / packed_ilr_sum - ref_ilr[i] / ref_ilr_sum).abs();
            assert!(itd_diff < 1e-6, "ITD PDF drift {itd_diff} at bin {i}");
            assert!(ilr_diff < 1e-6, "ILR PDF drift {ilr_diff} at bin {i}");
        }
    }

    #[test]
    fn stereo_ring_overflow_preserves_newest_samples_without_exceeding_capacity() {
        let mut ring = StereoRing::new();
        let mut ref_left = [0.0_f32; RING_CAP];
        let mut ref_right = [0.0_f32; RING_CAP];
        let mut ref_buffered = 0usize;

        // Advance read_pos off zero, then push past RING_CAP to exercise wrap + overwrite.
        let mut seq = 0usize;
        for step in 0..30 {
            let frames = if step % 3 == 0 { 480 } else { 320 };
            let mut interleaved = Vec::with_capacity(frames * 2);
            for _ in 0..frames {
                interleaved.push(seq as f32);
                interleaved.push(-(seq as f32));
                seq += 1;
            }
            ring.push_interleaved(&interleaved);
            if ref_buffered + frames > ref_left.len() {
                let keep = ref_left.len().saturating_sub(frames);
                ref_left.copy_within(ref_buffered.saturating_sub(keep)..ref_buffered, 0);
                ref_right.copy_within(ref_buffered.saturating_sub(keep)..ref_buffered, 0);
                ref_buffered = keep;
            }
            for (i, &[l, r]) in interleaved.as_chunks::<2>().0.iter().enumerate() {
                ref_left[ref_buffered + i] = l;
                ref_right[ref_buffered + i] = r;
            }
            ref_buffered += frames;
            assert_eq!(ring.buffered, ref_buffered);
            assert!(ring.buffered <= RING_CAP);
            if step == 5 {
                ring.advance_hop();
                ref_left.copy_within(HOP_SIZE..ref_buffered, 0);
                ref_right.copy_within(HOP_SIZE..ref_buffered, 0);
                ref_buffered -= HOP_SIZE;
            }
        }
        assert_eq!(ring.buffered, RING_CAP);
        for i in 0..ring.buffered {
            let idx = (ring.read_pos + i) & RING_MASK;
            assert_eq!(ring.left[idx], ref_left[i]);
            assert_eq!(ring.right[idx], ref_right[i]);
        }
    }

    #[test]
    fn iacc_side_channel_ffi_rejects_null_and_preserves_layout() {
        let mut output = NativeBinaspectIaccSnapshotV1::default();
        let null_result =
            unsafe { nsp_pipeline_binaspect_iacc_read_v1(std::ptr::null_mut(), &mut output) };
        assert_eq!(null_result, -1);
        assert_eq!(output.size, 32);
        assert_eq!(output.version, 1);
        let misaligned_result = unsafe {
            nsp_pipeline_binaspect_iacc_read_v1(
                std::ptr::dangling_mut::<std::ffi::c_void>(),
                &mut output,
            )
        };
        assert_eq!(misaligned_result, -1);
        assert_eq!(output, NativeBinaspectIaccSnapshotV1::default());
    }
}
