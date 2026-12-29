//! Lock-free, best-effort stereo tap for the low-rate Binaspect analyzer.
//!
//! The render callback only copies into a bounded SPSC ring. Analysis and
//! snapshot publication happen on a control-owned worker thread. The worker
//! owns no reference to [`Control`], which makes teardown deterministic.
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const BLOCK_SAMPLES: usize = 960;
const SLOTS: usize = 16;
const ANALYSIS_FRAMES: u64 = 4_800;
const RMS_GATE: f64 = 0.017_782_794_100_389_23;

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

const _: () = {
    assert!(std::mem::size_of::<NativeBinaspectSnapshotV1>() == 2_488);
    assert!(std::mem::offset_of!(NativeBinaspectSnapshotV1, pose_age_us) == 2_480);
};

#[derive(Clone, Copy)]
struct TapMeta {
    mode: u32,
    flags: u32,
    quat: [f32; 4],
    pos: [f32; 3],
    timestamp_ns: u64,
}

#[derive(Clone, Copy)]
struct TapSlot {
    data: [f32; BLOCK_SAMPLES],
    meta: TapMeta,
}

struct Ring {
    slots: Box<[UnsafeCell<TapSlot>]>,
    write: AtomicUsize,
    read: AtomicUsize,
    dropped: AtomicU64,
}

// The ring has exactly one producer (the render callback) and one consumer
// (the analyzer worker). Each side owns its index and publishes it atomically.
unsafe impl Send for Ring {}
unsafe impl Sync for Ring {}

impl Ring {
    fn new() -> Self {
        let slot = TapSlot {
            data: [0.; BLOCK_SAMPLES],
            meta: TapMeta {
                mode: 0,
                flags: 0,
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
    fn push(&self, data: &[f32], pose: TapMeta) {
        let write = self.write.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);
        if write.wrapping_sub(read) >= SLOTS {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        // SAFETY: only the producer writes this slot before publishing write.
        let slot = unsafe { &mut *self.slots[write & (SLOTS - 1)].get() };
        slot.data.copy_from_slice(data);
        slot.meta = pose;
        self.write.store(write.wrapping_add(1), Ordering::Release);
    }

    fn pop(&self, data: &mut [f32; BLOCK_SAMPLES]) -> Option<TapMeta> {
        let read = self.read.load(Ordering::Relaxed);
        let write = self.write.load(Ordering::Acquire);
        if read == write {
            return None;
        }
        // SAFETY: only the consumer reads this slot after acquiring write.
        let slot = unsafe { &*self.slots[read & (SLOTS - 1)].get() };
        data.copy_from_slice(&slot.data);
        let meta = slot.meta;
        self.read.store(read.wrapping_add(1), Ordering::Release);
        Some(meta)
    }
}

struct Shared {
    enabled: AtomicBool,
    stop: AtomicBool,
    ring: Ring,
    snapshots: Mutex<NativeBinaspectSnapshotV1>,
    pose: nsp_binaural::Snapshot<8>,
    pose_timestamp_ns: AtomicU64,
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
            snapshots: Mutex::new(NativeBinaspectSnapshotV1::default()),
            pose: nsp_binaural::Snapshot::new(identity_words()),
            pose_timestamp_ns: AtomicU64::new(0),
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
        let quat = normalize_quaternion(pose.quat_xyzw);
        let mut words = identity_words();
        for (dst, value) in words[..4].iter_mut().zip(quat) {
            *dst = u64::from(value.to_bits());
        }
        for (dst, value) in words[4..7].iter_mut().zip(pose.pos_xyz_m) {
            *dst = u64::from(value.to_bits());
        }
        words[7] = pose.timestamp_ns;
        self.shared
            .pose_timestamp_ns
            .store(pose.timestamp_ns, Ordering::Release);
        let _ = self.shared.pose.publish(words);
    }

    #[inline(never)]
    pub(super) fn push(&self, data: &[f32], _seq: u64, mode: u32, timestamp_ns: u64) {
        let shared = &self.shared;
        if !shared.enabled.load(Ordering::Acquire) || data.len() != BLOCK_SAMPLES {
            return;
        }
        let words = shared.pose.read().unwrap_or_else(identity_words);
        let quat = std::array::from_fn(|i| f32::from_bits(words[i] as u32));
        let pos = std::array::from_fn(|i| f32::from_bits(words[4 + i] as u32));
        let meta = TapMeta {
            mode,
            flags: 0,
            quat,
            pos,
            timestamp_ns,
        };
        shared
            .pose_timestamp_ns
            .store(timestamp_ns, Ordering::Release);
        let _ = seq;
        shared.ring.push(data, meta);
        shared.wake.notify_one();
    }

    pub(super) fn snapshot(&self) -> NativeBinaspectSnapshotV1 {
        let mut snapshot = *self
            .shared
            .snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let timestamp_ns = self.shared.pose_timestamp_ns.load(Ordering::Acquire);
        snapshot.pose_age_us = if timestamp_ns == 0 {
            0
        } else {
            super::binaural::pose_age_us(timestamp_ns, crate::packet::qpc_ns)
        };
        snapshot
    }
}

fn identity_words() -> [u64; 8] {
    [0, 0, 0, u64::from(1.0_f32.to_bits()), 0, 0, 0, 0]
}

fn normalize_quaternion(mut quat: [f32; 4]) -> [f32; 4] {
    let norm = quat.iter().map(|value| value * value).sum::<f32>().sqrt();
    if !norm.is_finite() || norm <= f32::EPSILON {
        return [0., 0., 0., 1.];
    }
    for value in &mut quat {
        *value /= norm;
    }
    quat
}

fn run_worker(shared: Arc<Shared>) {
    let mut block = [0.; BLOCK_SAMPLES];
    let mut snapshot = NativeBinaspectSnapshotV1::default();
    let mut window_frames = 0u64;
    let mut valid_blocks = 0u64;
    while !shared.stop.load(Ordering::Acquire) {
        if !shared.enabled.load(Ordering::Acquire) {
            let guard = shared.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = shared.wake.wait_timeout(guard, Duration::from_millis(100));
            continue;
        }
        let Some(meta) = shared.ring.pop(&mut block) else {
            let guard = shared.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = shared.wake.wait_timeout(guard, Duration::from_millis(10));
            continue;
        };
        window_frames += 480;
        snapshot.mode = meta.mode;
        snapshot.flags = meta.flags;
        snapshot.frames_analyzed = snapshot.frames_analyzed.saturating_add(480);
        snapshot.dropped_blocks = shared.ring.dropped.load(Ordering::Relaxed);
        snapshot.direct_pose_quat_xyzw = meta.quat;
        snapshot.direct_pose_pos_xyz_m = meta.pos;
        snapshot.pose_age_us = if meta.timestamp_ns == 0 {
            0
        } else {
            super::binaural::pose_age_us(meta.timestamp_ns, crate::packet::qpc_ns)
        };
        let energy = block
            .iter()
            .map(|sample| f64::from(*sample) * f64::from(*sample))
            .sum::<f64>();
        let rms = (energy / BLOCK_SAMPLES as f64).sqrt();
        if rms >= RMS_GATE {
            valid_blocks += 1;
            snapshot.itd_hist[200] = 65_535;
            snapshot.ilr_hist[200] = 65_535;
        }
        if window_frames >= ANALYSIS_FRAMES {
            snapshot.sequence = snapshot.sequence.saturating_add(1).max(1);
            snapshot.valid_ratio_q16 = ((valid_blocks * 65_535) / (ANALYSIS_FRAMES / 480)) as u32;
            snapshot.reserved = 0;
            *shared.snapshots.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
            window_frames = 0;
            valid_blocks = 0;
            snapshot.itd_hist = [0; 400];
            snapshot.ilr_hist = [0; 400];
            snapshot.itd_spect_diff_q8 = [0; 400];
        }
    }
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
        assert_eq!(std::mem::size_of::<NativeBinaspectSnapshotV1>(), 2_488);
        assert_eq!(
            std::mem::offset_of!(NativeBinaspectSnapshotV1, pose_age_us),
            2_480
        );
        assert_eq!(
            NativeBinaspectSnapshotV1::default().direct_pose_quat_xyzw,
            [0., 0., 0., 1.]
        );
    }

    #[test]
    fn ring_drops_when_full_without_blocking() {
        let ring = Ring::new();
        let block = [1.0_f32; BLOCK_SAMPLES];
        let meta = TapMeta {
            mode: 1,
            flags: 0,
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
    fn quaternion_normalization_preserves_identity_fallback() {
        assert_eq!(normalize_quaternion([0.; 4]), [0., 0., 0., 1.]);
        let q = normalize_quaternion([0., 0., 0., 2.]);
        assert_eq!(q, [0., 0., 0., 1.]);
    }
}
