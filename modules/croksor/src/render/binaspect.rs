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
const HOP_SIZE: usize = 1024;
const ANALYSIS_FRAMES: usize = 4800;
const RMS_GATE: f64 = 0.017_782_794_100_389_23;
pub const FLAG_POSE_VALID: u32 = 0x01;
pub const FLAG_POSE_STALE: u32 = 0x02;
pub const FLAG_EXT_METRICS: u32 = 0x20;

const _: () = assert!(SLOTS.is_power_of_two());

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
};

#[derive(Clone, Copy)]
struct TapMeta {
    mode: u32,
    quat: [f32; 4],
    pos: [f32; 3],
    timestamp_ns: u64,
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
            meta: TapMeta {
                mode: 0,
                quat: [0., 0., 0., 1.],
                pos: [0.; 3],
                timestamp_ns: 0,
            },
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
        let valid =
            norm.is_finite() && norm > f32::EPSILON && pose.quat_xyzw.iter().all(|v| v.is_finite());
        let quat = if valid {
            normalize_quaternion(pose.quat_xyzw)
        } else {
            [0., 0., 0., 1.]
        };
        let mut words = identity_words();
        for (dst, value) in words[..4].iter_mut().zip(quat) {
            *dst = u64::from(value.to_bits());
        }
        for (dst, value) in words[4..7].iter_mut().zip(pose.pos_xyz_m) {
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
    pub(super) fn push(&self, data: &[f32], _seq: u64, mode: u32, timestamp_ns: u64) {
        if !self.shared.enabled.load(Ordering::Acquire)
            || data.len() < 2
            || data.len() > BLOCK_SAMPLES
            || data.len() % 2 != 0
        {
            return;
        }
        let words = self.shared.pose.read().unwrap_or_else(identity_words);
        let quat = std::array::from_fn(|i| f32::from_bits(words[i] as u32));
        let pos = std::array::from_fn(|i| f32::from_bits(words[4 + i] as u32));
        self.shared
            .pose_timestamp_ns
            .store(timestamp_ns, Ordering::Release);
        self.shared.ring.push(
            data,
            TapMeta {
                mode,
                quat,
                pos,
                timestamp_ns,
            },
        );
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
        snapshot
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

fn quantize_i16(value: f64, scale: f64) -> i16 {
    (value.clamp(-1.0, 1.0) * scale).round() as i16
}
fn corr(left: &[f32], right: &[f32], lag: isize) -> f64 {
    let (start_l, start_r) = if lag >= 0 {
        (lag as usize, 0)
    } else {
        (0, (-lag) as usize)
    };
    let n = left
        .len()
        .saturating_sub(start_l)
        .min(right.len().saturating_sub(start_r));
    if n == 0 {
        return 0.;
    }
    let mut xy = 0.;
    let mut xx = 0.;
    let mut yy = 0.;
    for i in 0..n {
        let l = f64::from(left[start_l + i]);
        let r = f64::from(right[start_r + i]);
        xy += l * r;
        xx += l * l;
        yy += r * r;
    }
    xy / (xx.sqrt() * yy.sqrt() + 1e-12)
}

fn run_worker(shared: Arc<Shared>) {
    let mut slot = [0.; BLOCK_SAMPLES];
    let mut left = Vec::with_capacity(8192);
    let mut right = Vec::with_capacity(8192);
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(ANALYSIS_SIZE);
    let hann: Vec<f32> = (0..ANALYSIS_SIZE)
        .map(|i| {
            let phase = std::f64::consts::TAU * i as f64 / (ANALYSIS_SIZE - 1) as f64;
            (0.5 - 0.5 * phase.cos()) as f32
        })
        .collect();
    let mut snapshot = NativeBinaspectSnapshotV2::default();
    let mut itd_acc = [0f64; 400];
    let mut ilr_acc = [0f64; 400];
    let mut total_hops = 0u64;
    let mut valid_hops = 0u64;
    let mut stream_frames = 0usize;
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
        for pair in slot[..len].chunks_exact(2) {
            left.push(pair[0]);
            right.push(pair[1]);
        }
        stream_frames += len / 2;
        snapshot.mode = meta.mode;
        snapshot.frames_analyzed = snapshot.frames_analyzed.saturating_add((len / 2) as u64);
        snapshot.dropped_blocks = shared.ring.dropped.load(Ordering::Relaxed);
        snapshot.direct_pose_quat_xyzw = meta.quat;
        snapshot.direct_pose_pos_xyz_m = meta.pos;
        while left.len() >= ANALYSIS_SIZE {
            total_hops += 1;
            let rms = (left[..ANALYSIS_SIZE]
                .iter()
                .map(|v| f64::from(*v) * f64::from(*v))
                .sum::<f64>()
                / ANALYSIS_SIZE as f64)
                .sqrt();
            if rms >= RMS_GATE {
                valid_hops += 1;
                let mut best_lag = 0isize;
                let mut best = f64::NEG_INFINITY;
                for lag in -42isize..=42 {
                    let c = corr(&left[..ANALYSIS_SIZE], &right[..ANALYSIS_SIZE], lag);
                    if c > best {
                        best = c;
                        best_lag = lag;
                    }
                }
                let itd_bin = ((best_lag as f64 * 1_000_000.0 / 48_000.0 + 880.0) / 4.4)
                    .round()
                    .clamp(0., 399.) as usize;
                itd_acc[itd_bin] += best.max(0.);
                let mut high_l = 0.;
                let mut high_r = 0.;
                let mut power = 0.;
                let mut buf_l = vec![Complex::new(0., 0.); ANALYSIS_SIZE];
                let mut buf_r = vec![Complex::new(0., 0.); ANALYSIS_SIZE];
                for i in 0..ANALYSIS_SIZE {
                    buf_l[i] = Complex::new(left[i] * hann[i], 0.);
                    buf_r[i] = Complex::new(right[i] * hann[i], 0.);
                }
                fft.process(&mut buf_l);
                fft.process(&mut buf_r);
                let mut entropy_sum = 0.;
                let mut entropy = 0.;
                for k in 4..=393 {
                    let ml = f64::from(buf_l[k].norm());
                    let mr = f64::from(buf_r[k].norm());
                    let p = ml * ml + mr * mr;
                    power += p;
                    if (145..=393).contains(&k) {
                        high_l += ml;
                        high_r += mr;
                    }
                }
                let ratio = (high_l - high_r) / (high_l + high_r + 1e-12);
                let ilr_bin =
                    (((ratio.clamp(-1., 1.).powi(3) + 1.0) * 0.5) * 399.0).round() as usize;
                ilr_acc[ilr_bin] += power.max(0.);
                for k in 1..=ANALYSIS_SIZE / 2 {
                    let p = f64::from(buf_l[k].norm_sqr() + buf_r[k].norm_sqr());
                    if p > 0. {
                        entropy_sum += p;
                        entropy += p * p.ln();
                    }
                }
                if entropy_sum > 0. {
                    snapshot.spectral_entropy_q16 = ((-(entropy / entropy_sum).ln()
                        / ((ANALYSIS_SIZE / 2) as f64).ln())
                    .clamp(0., 1.)
                        * 65_535.)
                        .round() as u16;
                }
                snapshot.zero_lag_ic_q15 = quantize_i16(
                    corr(&left[..ANALYSIS_SIZE], &right[..ANALYSIS_SIZE], 0),
                    32_767.,
                );
                snapshot.band_ic_low_q15 = quantize_i16(best, 32_767.);
                snapshot.band_ic_high_q15 = quantize_i16(ratio.abs(), 32_767.);
            }
            left.drain(..HOP_SIZE);
            right.drain(..HOP_SIZE);
            if stream_frames >= ANALYSIS_FRAMES {
                let itd_sum: f64 = itd_acc.iter().sum();
                let ilr_sum: f64 = ilr_acc.iter().sum();
                for i in 0..400 {
                    snapshot.itd_hist[i] = if itd_sum > 0. {
                        (itd_acc[i] / itd_sum * 65_535.).round() as u16
                    } else {
                        0
                    };
                    snapshot.ilr_hist[i] = if ilr_sum > 0. {
                        (ilr_acc[i] / ilr_sum * 65_535.).round() as u16
                    } else {
                        0
                    };
                    snapshot.itd_spect_diff_q8[i] =
                        (((f64::from(snapshot.itd_hist[i]) - f64::from(snapshot.ilr_hist[i]))
                            / 65_535.0
                            * 100.0
                            * 256.0)
                            .round()
                            .clamp(-32768., 32767.)) as i16;
                }
                snapshot.sequence = snapshot.sequence.saturating_add(1).max(1);
                snapshot.valid_ratio_q16 =
                    ((valid_hops as f64 / total_hops.max(1) as f64) * 65_535.).round() as u32;
                snapshot.flags = FLAG_EXT_METRICS;
                *shared.snapshots.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
                itd_acc = [0.; 400];
                ilr_acc = [0.; 400];
                total_hops = 0;
                valid_hops = 0;
                stream_frames = 0;
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_binaspect_read_v2(
    p: *mut std::ffi::c_void,
    out: *mut NativeBinaspectSnapshotV2,
) -> i32 {
    std::panic::catch_unwind(|| {
        if p.is_null() || out.is_null() || !out.is_aligned() {
            return -1;
        }
        let pipeline = unsafe { p.cast::<super::Pipeline>().as_ref() }
            .ok_or(())
            .ok();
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
        let meta = TapMeta {
            mode: 1,
            quat: [0., 0., 0., 1.],
            pos: [0.; 3],
            timestamp_ns: 0,
        };
        for _ in 0..SLOTS {
            ring.push(&block, meta);
        }
        ring.push(&block, meta);
        assert_eq!(ring.dropped.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn accepts_short_stereo_chunks() {
        let ring = Ring::new();
        let meta = TapMeta {
            mode: 0,
            quat: [0., 0., 0., 1.],
            pos: [0.; 3],
            timestamp_ns: 0,
        };
        ring.push(&[0.; 2], meta);
        let mut out = [0.; BLOCK_SAMPLES];
        assert_eq!(ring.pop(&mut out).map(|(_, n)| n), Some(2));
    }
    #[test]
    fn quaternion_invalid_falls_back_to_identity() {
        assert_eq!(normalize_quaternion([0.; 4]), [0., 0., 0., 1.]);
    }
}
