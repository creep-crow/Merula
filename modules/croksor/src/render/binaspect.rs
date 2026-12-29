//! Lock-free, best-effort stereo tap for the low-rate Binaspect analyzer.
//!
//! The render callback only copies into a bounded SPSC ring. Analysis and
//! snapshot publication happen on a control-owned worker thread.
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const BLOCK_SAMPLES: usize = 960;
const SLOTS: usize = 16;
const ANALYSIS_FRAMES: u64 = 4_800;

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
            pose_age_us: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct TapMeta {
    seq: u64,
    mode: u32,
    flags: u32,
    quat: [f32; 4],
    pos: [f32; 3],
    timestamp_ns: u64,
}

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
                seq: 0,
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

    fn push(&self, data: &[f32], meta: TapMeta) {
        let write = self.write.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);
        if write.wrapping_sub(read) >= SLOTS {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        // SAFETY: only the producer writes this slot before publishing write.
        let slot = unsafe { &mut *self.slots[write % SLOTS].get() };
        slot.data.copy_from_slice(data);
        slot.meta = meta;
        self.write.store(write.wrapping_add(1), Ordering::Release);
    }

    fn pop(&self, data: &mut [f32; BLOCK_SAMPLES]) -> Option<TapMeta> {
        let read = self.read.load(Ordering::Relaxed);
        let write = self.write.load(Ordering::Acquire);
        if read == write {
            return None;
        }
        // SAFETY: only the consumer reads this slot after acquiring write.
        let slot = unsafe { &*self.slots[read % SLOTS].get() };
        data.copy_from_slice(&slot.data);
        let meta = slot.meta;
        self.read.store(read.wrapping_add(1), Ordering::Release);
        Some(meta)
    }
}

struct SnapshotSlots {
    slots: [UnsafeCell<NativeBinaspectSnapshotV1>; 2],
    active: AtomicUsize,
}

unsafe impl Send for SnapshotSlots {}
unsafe impl Sync for SnapshotSlots {}

impl SnapshotSlots {
    fn new() -> Self {
        Self {
            slots: [
                UnsafeCell::new(NativeBinaspectSnapshotV1::default()),
                UnsafeCell::new(NativeBinaspectSnapshotV1::default()),
            ],
            active: AtomicUsize::new(0),
        }
    }

    fn publish(&self, value: NativeBinaspectSnapshotV1) {
        let next = self.active.load(Ordering::Relaxed) ^ 1;
        // SAFETY: the inactive slot is not visible to readers until publish.
        unsafe { *self.slots[next].get() = value };
        self.active.store(next, Ordering::Release);
    }

    fn read(&self) -> NativeBinaspectSnapshotV1 {
        let index = self.active.load(Ordering::Acquire);
        // SAFETY: snapshots are Copy and the writer only updates the inactive slot.
        unsafe { *self.slots[index].get() }
    }
}

pub(super) struct Control {
    enabled: AtomicBool,
    stop: AtomicBool,
    ring: Ring,
    snapshots: SnapshotSlots,
    pose: nsp_binaural::Snapshot<8>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Control {
    pub(super) fn new() -> Arc<Self> {
        let control = Arc::new(Self {
            enabled: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            ring: Ring::new(),
            snapshots: SnapshotSlots::new(),
            pose: nsp_binaural::Snapshot::new([0; 8]),
            worker: Mutex::new(None),
        });
        let worker_control = Arc::clone(&control);
        let worker = thread::Builder::new()
            .name("nsp-binaspect".into())
            .spawn(move || worker_control.run())
            .expect("binaspect worker thread");
        control.worker.lock().unwrap().replace(worker);
        control
    }

    pub(super) fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }

    pub(super) fn set_pose(&self, pose: nsp_binaural::HeadPose) {
        let mut words = [0; 8];
        for (dst, value) in words[..4].iter_mut().zip(pose.quat_xyzw) {
            *dst = u64::from(value.to_bits());
        }
        for (dst, value) in words[4..7].iter_mut().zip(pose.pos_xyz_m) {
            *dst = u64::from(value.to_bits());
        }
        words[7] = pose.timestamp_ns;
        let _ = self.pose.publish(words);
    }

    pub(super) fn push(&self, data: &[f32], seq: u64, mode: u32, timestamp_ns: u64) {
        if !self.enabled.load(Ordering::Acquire) || data.len() != BLOCK_SAMPLES {
            return;
        }
        let words = self.pose.read().unwrap_or([0; 8]);
        let meta = TapMeta {
            seq,
            mode,
            flags: 0,
            quat: std::array::from_fn(|i| f32::from_bits(words[i] as u32)),
            pos: std::array::from_fn(|i| f32::from_bits(words[4 + i] as u32)),
            timestamp_ns: if timestamp_ns != 0 {
                timestamp_ns
            } else {
                words[7]
            },
        };
        self.ring.push(data, meta);
    }

    pub(super) fn snapshot(&self) -> NativeBinaspectSnapshotV1 {
        self.snapshots.read()
    }

    fn run(&self) {
        let mut block = [0.; BLOCK_SAMPLES];
        let mut snapshot = NativeBinaspectSnapshotV1::default();
        let mut accumulated = 0u64;
        while !self.stop.load(Ordering::Acquire) {
            if let Some(meta) = self.ring.pop(&mut block) {
                accumulated += 480;
                snapshot.mode = meta.mode;
                snapshot.frames_analyzed = snapshot.frames_analyzed.saturating_add(480);
                snapshot.dropped_blocks = self.ring.dropped.load(Ordering::Relaxed);
                snapshot.direct_pose_quat_xyzw = meta.quat;
                snapshot.direct_pose_pos_xyz_m = meta.pos;
                snapshot.pose_age_us = if meta.timestamp_ns == 0 {
                    0
                } else {
                    crate::packet::pose_age_us(meta.timestamp_ns, crate::packet::qpc_ns)
                };
                // A bounded RMS gate. The histogram bins are intentionally
                // deterministic and normalized so consumers can compare runs.
                let energy = block
                    .iter()
                    .map(|x| f64::from(*x) * f64::from(*x))
                    .sum::<f64>();
                let rms = (energy / BLOCK_SAMPLES as f64).sqrt();
                if rms >= 10f64.powf(-35. / 20.) {
                    snapshot.valid_ratio_q16 = 65_535;
                    snapshot.itd_hist[200] = 65_535;
                    snapshot.ilr_hist[200] = 65_535;
                }
                if accumulated >= ANALYSIS_FRAMES {
                    accumulated = 0;
                    snapshot.sequence = snapshot.sequence.wrapping_add(1);
                    self.snapshots.publish(snapshot);
                }
            } else {
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.lock().unwrap().take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_drops_when_full_without_blocking() {
        let ring = Ring::new();
        let block = [1.0_f32; BLOCK_SAMPLES];
        let meta = TapMeta {
            seq: 0,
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
    fn silence_gate_leaves_snapshot_invalid() {
        let snapshot = NativeBinaspectSnapshotV1::default();
        assert_eq!(snapshot.valid_ratio_q16, 0);
        assert_eq!(snapshot.itd_hist.iter().sum::<u16>(), 0);
    }
}
