use std::sync::atomic::{AtomicU64, Ordering};

/// Listener head orientation & optional 6DoF offset in world space (right-handed, unit quaternion).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeadPose {
    pub quat_xyzw: [f32; 4], // Identity = [0.0, 0.0, 0.0, 1.0]
    pub pos_xyz_m: [f32; 3], // [0.0; 3] for pure 3DoF
    pub timestamp_ns: u64,   // QPC nanoseconds from tracker producer
    pub flags: u32, // bit 0 = tracking active, bit 1 = 6DoF pos valid, bit 2 = recenter pulse
}

impl Default for HeadPose {
    fn default() -> Self {
        Self {
            quat_xyzw: [0.0, 0.0, 0.0, 1.0],
            pos_xyz_m: [0.0; 3],
            timestamp_ns: 0,
            flags: 0,
        }
    }
}

/// Atomic payload words avoid data races even when the reader is preempted.
/// A contended producer returns false. A reader never waits for a writer.
pub struct Snapshot<const N: usize> {
    epoch: AtomicU64,
    words: [AtomicU64; N],
}
impl<const N: usize> Snapshot<N> {
    pub fn new(words: [u64; N]) -> Self {
        Self {
            epoch: AtomicU64::new(0),
            words: words.map(AtomicU64::new),
        }
    }
    pub fn publish(&self, value: [u64; N]) -> bool {
        let seq = self.epoch.load(Ordering::SeqCst);
        if seq & 1 != 0
            || self
                .epoch
                .compare_exchange(seq, seq.wrapping_add(1), Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return false;
        }
        for (word, v) in self.words.iter().zip(value) {
            word.store(v, Ordering::SeqCst);
        }
        self.epoch.store(seq.wrapping_add(2), Ordering::SeqCst);
        true
    }
    pub fn read(&self) -> Option<[u64; N]> {
        for _ in 0..3 {
            let start = self.epoch.load(Ordering::SeqCst);
            if start & 1 == 0 {
                let value = std::array::from_fn(|i| self.words[i].load(Ordering::SeqCst));
                if self.epoch.load(Ordering::SeqCst) == start {
                    return Some(value);
                }
            }
        }
        None
    }
}
pub struct AtomicHeadPoseSlot(Snapshot<9>);
impl Default for AtomicHeadPoseSlot {
    fn default() -> Self {
        Self::new()
    }
}
impl AtomicHeadPoseSlot {
    pub fn new() -> Self {
        Self(Snapshot::new([
            0,
            0,
            0,
            1f32.to_bits() as u64,
            0,
            0,
            0,
            0,
            0,
        ]))
    }
    pub fn publish(&self, mut pose: HeadPose) -> bool {
        let norm = pose.quat_xyzw.iter().map(|v| v * v).sum::<f32>().sqrt();
        if !norm.is_finite() || norm < 1e-6 || !pose.pos_xyz_m.iter().all(|x| x.is_finite()) {
            return false;
        }
        pose.quat_xyzw = pose.quat_xyzw.map(|v| v / norm);
        let mut w = [0; 9];
        for (v, x) in w
            .iter_mut()
            .zip(pose.quat_xyzw.into_iter().chain(pose.pos_xyz_m))
        {
            *v = x.to_bits() as u64;
        }
        w[7] = pose.timestamp_ns;
        w[8] = pose.flags.into();
        self.0.publish(w)
    }
    pub fn try_load(&self) -> Option<HeadPose> {
        let w = self.0.read()?;
        let f = |i: usize| f32::from_bits(w[i] as u32);
        Some(HeadPose {
            quat_xyzw: std::array::from_fn(f),
            pos_xyz_m: std::array::from_fn(|i| f(i + 4)),
            timestamp_ns: w[7],
            flags: w[8] as u32,
        })
    }
    pub fn load(&self) -> HeadPose {
        self.try_load().unwrap_or_default()
    }
}
impl HeadPose {
    /// Quaternion axes are right/front/up. Apply the inverse rotation after translation.
    pub fn relative(&self, mut p: [f64; 3]) -> [f64; 3] {
        if self.flags & 1 == 0 {
            return p;
        }
        if self.flags & 2 != 0 {
            for (v, d) in p.iter_mut().zip(self.pos_xyz_m) {
                *v -= d as f64;
            }
        }
        let [x, y, z, w] = self.quat_xyzw.map(f64::from);
        let [a, b, c] = [p[0], -p[2], p[1]];
        let (u, v, t) = (
            2. * (y * c - z * b),
            2. * (z * a - x * c),
            2. * (x * b - y * a),
        );
        [
            a - w * u + y * t - z * v,
            c - w * t + x * v - y * u,
            -(b - w * v + z * u - x * t),
        ]
    }
}
