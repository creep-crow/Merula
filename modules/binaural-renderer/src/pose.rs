use std::sync::atomic::{AtomicU64, Ordering};

mod timeline;
pub use timeline::{POSE_STEP_FRAMES, PoseStatus, PoseTimeline};

pub(crate) const MAX_COORD_M: f64 = 1e6;
const TRACKING: u32 = 1;
const POSITION_VALID: u32 = 2;
const RECENTER: u32 = 4;

/// Both tracker fields use the same right-handed world axes (right, front, up).
/// Scene points and directions use Windows axes (right, up, back).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeadPose {
    /// Unit orientation from head to world, scalar last.
    pub quat_xyzw: [f32; 4],
    /// Listener displacement in metres, ignored in 3DoF mode.
    pub pos_xyz_m: [f32; 3],
    /// Monotonic Windows QPC nanoseconds, or zero for an untimed sample.
    pub timestamp_ns: u64,
    /// Bit 0 activates tracking, bit 1 enables translation, bit 2 carries a recenter pulse.
    pub flags: u32,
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
        self.publish_if(value, |_, _| true)
    }
    fn publish_if(
        &self,
        mut value: [u64; N],
        prepare: impl FnOnce(&[AtomicU64; N], &mut [u64; N]) -> bool,
    ) -> bool {
        let seq = self.epoch.load(Ordering::Acquire);
        // Check policy before claiming the slot. The CAS also validates that
        // the words examined by the policy still belong to this generation.
        if seq & 1 != 0
            || !prepare(&self.words, &mut value)
            || self
                .epoch
                .compare_exchange(
                    seq,
                    seq.wrapping_add(1),
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                )
                .is_err()
        {
            return false;
        }
        for (word, v) in self.words.iter().zip(value) {
            word.store(v, Ordering::Release);
        }
        self.epoch.store(seq.wrapping_add(2), Ordering::Release);
        true
    }
    pub fn read(&self) -> Option<[u64; N]> {
        for _ in 0..3 {
            // The even epoch publishes all preceding words. If any word comes
            // from a later writer, its release/acquire pair also orders that
            // writer's odd CAS before our final epoch check, forcing a retry.
            let start = self.epoch.load(Ordering::Acquire);
            if start & 1 == 0 {
                let value = std::array::from_fn(|i| self.words[i].load(Ordering::Acquire));
                if self.epoch.load(Ordering::Acquire) == start {
                    return Some(value);
                }
            }
        }
        None
    }
}

const TIMESTAMP: usize = 7;
const FLAGS: usize = 8;
const UPPER: u64 = u64::MAX << 32;
const HAS_ORIGIN: u64 = 1 << 63;
const GENERATION_STEP: u64 = 1 << 32;

/// The low halves of words 0..7 and 8 are the raw packet. The high halves
/// hold the reference position and orientation and a reference generation.
/// A single epoch protects both. This latches even a one-report recenter
/// request when several device reports arrive between render callbacks.
pub struct AtomicHeadPoseSlot(Snapshot<9>);
impl Default for AtomicHeadPoseSlot {
    fn default() -> Self {
        Self::new()
    }
}
impl AtomicHeadPoseSlot {
    pub fn new() -> Self {
        Self(Snapshot::new(HeadPose::default().words()))
    }
    /// Reject malformed, stale or contended samples without replacing the last good pose.
    /// Disabling tracking or publishing an untimed sample resets the timestamp baseline.
    pub fn publish(&self, mut pose: HeadPose) -> bool {
        let norm = pose.quat_xyzw.iter().map(|v| v * v).sum::<f32>().sqrt();
        if !norm.is_finite()
            || norm < 1e-6
            || pose.flags & !(TRACKING | POSITION_VALID | RECENTER) != 0
            || !pose.valid_position()
        {
            return false;
        }
        pose.quat_xyzw = pose.quat_xyzw.map(|v| v / norm);
        self.0.publish_if(pose.words(), |current, next| {
            let flags = current[FLAGS].load(Ordering::Relaxed);
            let enabled = pose.flags & TRACKING != 0;
            if enabled
                && pose.timestamp_ns != 0
                && flags & u64::from(TRACKING) != 0
                && current[TIMESTAMP].load(Ordering::Relaxed) > pose.timestamp_ns
            {
                return false;
            }
            if !enabled || pose.flags & RECENTER != 0 {
                // Invalidate the previous predictor even if the disable or
                // recenter packet is overwritten before a reader sees it.
                next[FLAGS] |= flags.wrapping_add(GENERATION_STEP) & (UPPER ^ HAS_ORIGIN);
                if enabled {
                    next[FLAGS] |= HAS_ORIGIN;
                    let n = if pose.flags & POSITION_VALID != 0 {
                        7
                    } else {
                        4
                    };
                    for word in &mut next[..n] {
                        *word |= *word << 32;
                    }
                }
            } else {
                next[FLAGS] |= flags & UPPER;
                if flags & HAS_ORIGIN != 0 {
                    for (dst, src) in next[..TIMESTAMP].iter_mut().zip(current) {
                        *dst |= src.load(Ordering::Relaxed) & UPPER;
                    }
                }
            }
            true
        })
    }
    /// Latest raw normalized packet, before applying any recenter reference.
    pub fn try_load(&self) -> Option<HeadPose> {
        self.0.read().map(HeadPose::from_words)
    }
    /// Defaults to inactive on contention. Renderers retain their last pose via `PoseTimeline`.
    pub fn load(&self) -> HeadPose {
        self.try_load().unwrap_or_default()
    }
}
impl HeadPose {
    fn from_words(w: [u64; 9]) -> Self {
        let f = |i: usize| f32::from_bits(w[i] as u32);
        Self {
            quat_xyzw: std::array::from_fn(f),
            pos_xyz_m: std::array::from_fn(|i| f(i + 4)),
            timestamp_ns: w[TIMESTAMP],
            flags: w[FLAGS] as u32,
        }
    }
    fn valid_position(&self) -> bool {
        self.pos_xyz_m
            .iter()
            .all(|x| f64::from(x.abs()) <= MAX_COORD_M)
    }

    fn words(self) -> [u64; 9] {
        let mut w = [0; 9];
        for (word, x) in w
            .iter_mut()
            .zip(self.quat_xyzw.into_iter().chain(self.pos_xyz_m))
        {
            *word = x.to_bits().into();
        }
        w[TIMESTAMP] = self.timestamp_ns;
        w[FLAGS] = self.flags.into();
        w
    }

    /// Transform a world point to head space, retaining Windows axes.
    pub fn relative(&self, point: [f64; 3]) -> [f64; 3] {
        self.transform(point, self.flags & POSITION_VALID != 0)
    }

    /// Far-field bed direction in Windows axes. Translation cannot move a direction.
    pub fn relative_direction(&self, direction: [f64; 3]) -> [f64; 3] {
        self.transform(direction, false)
    }

    /// World-space vector from the listener to a finite source. Remain in
    /// Windows axes until the shared HOA field has been encoded.
    pub(crate) fn translated(&self, point: [f64; 3]) -> [f64; 3] {
        let both = TRACKING | POSITION_VALID;
        if self.flags & both != both || !self.valid_position() {
            return point;
        }
        let [right, front, up] = self.pos_xyz_m.map(f64::from);
        [point[0] - right, point[1] - up, point[2] + front]
    }

    fn transform(&self, p: [f64; 3], translate: bool) -> [f64; 3] {
        if self.flags & TRACKING == 0 || (translate && !self.valid_position()) {
            return p;
        }
        let p = if translate { self.translated(p) } else { p };
        let rfu = [p[0], -p[2], p[1]];
        // Inverse quaternion rotation in tracker axes, then back to Windows.
        let [x, y, z, w] = self.quat_xyzw.map(f64::from);
        // Even a normalized f32 quaternion loses unit length on rounding.
        // Correct the scale in f64 so distant points retain their radius.
        let norm_sq = x * x + y * y + z * z + w * w;
        if !norm_sq.is_finite() || norm_sq < 1e-12 {
            return p;
        }
        let scale = 2. / norm_sq;
        let [a, b, c] = rfu;
        let (u, v, t) = (
            scale * (y * c - z * b),
            scale * (z * a - x * c),
            scale * (x * b - y * a),
        );
        [
            a - w * u + y * t - z * v,
            c - w * t + x * v - y * u,
            -(b - w * v + z * u - x * t),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{f32::consts::FRAC_1_SQRT_2, sync::Barrier, thread};

    #[test]
    fn subtract_tracker_translation_before_rotation_and_only_for_points() {
        // In Windows axes the listener is at [1, 3, -2], facing left.
        let s = FRAC_1_SQRT_2;
        let pose = HeadPose {
            quat_xyzw: [0., 0., s, s],
            pos_xyz_m: [1., 2., 3.],
            flags: TRACKING | POSITION_VALID,
            ..Default::default()
        };
        let point = [4., 5., -6.];
        assert_eq!(pose.relative([1., 3., -2.]), [0.; 3]);
        assert_close(pose.relative(point), [4., 2., 3.]);
        assert_close(pose.relative_direction([0., 0., -1.]), [1., 0., 0.]);
        let stationary = HeadPose {
            flags: TRACKING,
            ..pose
        };
        assert_eq!(stationary.relative(point), pose.relative_direction(point));
        let off = HeadPose {
            flags: POSITION_VALID,
            ..pose
        };
        assert_eq!(off.relative(point), point);
        assert_eq!(off.relative_direction(point), point);
    }

    fn assert_close(got: [f64; 3], expected: [f64; 3]) {
        for (a, b) in got.into_iter().zip(expected) {
            assert!((a - b).abs() < 1e-6, "{got:?} != {expected:?}");
        }
    }

    #[test]
    fn pitch_roll_and_yaw_keep_the_same_axes_for_both_quaternion_signs() {
        let front = [0., 0., -1.];
        let right = [1., 0., 0.];
        let up = [0., 1., 0.];
        for s in [FRAC_1_SQRT_2, -FRAC_1_SQRT_2] {
            for (quat_xyzw, world, expected) in [
                ([s, 0., 0., s], front, [0., -1., 0.]),
                ([0., s, 0., s], right, up),
                ([0., 0., s, s], front, right),
            ] {
                let pose = HeadPose {
                    quat_xyzw,
                    flags: TRACKING,
                    ..Default::default()
                };
                assert_close(pose.relative(world), expected);
                assert_close(pose.relative_direction(world), expected);
            }
        }
    }

    #[test]
    fn inverse_of_oblique_rotation_preserves_distance_even_at_scene_bounds() {
        let pose = HeadPose {
            quat_xyzw: [0.2, 0.4, -0.4, 0.8],
            flags: TRACKING,
            ..Default::default()
        };
        let inverse = HeadPose {
            quat_xyzw: [-0.2, -0.4, 0.4, 0.8],
            ..pose
        };
        for point in [[0.37, -0.81, 0.15], [1e6, -4e5, -6e5]] {
            assert_close(inverse.relative(pose.relative(point)), point);
        }
    }

    #[test]
    fn invalid_packets_leave_the_last_normalized_pose_intact() {
        let slot = AtomicHeadPoseSlot::new();
        assert_eq!(slot.try_load(), Some(HeadPose::default()));
        let valid = HeadPose {
            quat_xyzw: [0., 0., -3., 4.],
            pos_xyz_m: [1e6, -1e6, 0.25],
            timestamp_ns: u64::MAX,
            flags: TRACKING | POSITION_VALID | RECENTER,
        };
        assert!(slot.publish(valid));
        let expected = HeadPose {
            quat_xyzw: [0., 0., -0.6, 0.8],
            ..valid
        };
        assert_eq!(slot.try_load(), Some(expected));
        for bad in [0., 1e-7, f32::MAX, f32::NAN, f32::INFINITY] {
            assert!(!slot.publish(HeadPose {
                quat_xyzw: [bad, 0., 0., 0.],
                ..valid
            }));
        }
        for bad in [1_000_001., -1_000_001., f32::NAN, f32::NEG_INFINITY] {
            let invalid = HeadPose {
                pos_xyz_m: [0., bad, 0.],
                ..valid
            };
            assert!(!slot.publish(invalid));
            assert_eq!(invalid.relative([0., 0., -1.]), [0., 0., -1.]);
        }
        assert!(!slot.publish(HeadPose { flags: 8, ..valid }));
        assert_eq!(slot.try_load(), Some(expected));
    }

    #[test]
    fn tracking_rejects_stale_packets_and_allows_untimed_or_disabled_reset() {
        let slot = AtomicHeadPoseSlot::new();
        let pose = HeadPose {
            flags: TRACKING,
            timestamp_ns: 9,
            ..Default::default()
        };
        let older = HeadPose {
            timestamp_ns: 8,
            ..pose
        };
        assert!(slot.publish(pose));
        assert!(!slot.publish(older));
        assert_eq!(slot.try_load(), Some(pose));
        assert!(slot.publish(HeadPose {
            timestamp_ns: 0,
            ..pose
        }));
        assert!(slot.publish(older));
        assert!(slot.publish(HeadPose { flags: 0, ..pose }));
        assert!(slot.publish(older));
        assert_eq!(slot.try_load(), Some(older));
    }

    #[test]
    fn snapshots_handle_preempted_writers_and_epoch_wrap() {
        let snapshot = Snapshot::new([0, 0]);
        snapshot.epoch.store(u64::MAX, Ordering::Relaxed);
        assert_eq!(snapshot.read(), None);
        assert!(!snapshot.publish([1, 2]));
        snapshot.epoch.store(u64::MAX - 1, Ordering::Relaxed);
        assert!(snapshot.publish([3, 4]));
        assert_eq!(snapshot.read(), Some([3, 4]));
    }

    #[test]
    fn preempted_writer_preserves_complete_rendered_pose_and_reference() {
        let slot = AtomicHeadPoseSlot::new();
        let report = HeadPose {
            pos_xyz_m: [1., 2., 3.],
            timestamp_ns: 10,
            flags: TRACKING | POSITION_VALID | RECENTER,
            ..HeadPose::default()
        };
        assert!(slot.publish(report));
        let mut timeline = PoseTimeline::default();
        let good = timeline.sample(&slot, 10, 0, 120);
        assert_eq!(good.pos_xyz_m, [0.; 3]);
        slot.0.epoch.store(3, Ordering::Release);
        assert!(!slot.publish(HeadPose::default()));
        assert!(slot.try_load().is_none());
        assert_eq!(timeline.sample(&slot, 1000, 0, 120), good);
        assert!(timeline.status().contended);
        slot.0.epoch.store(4, Ordering::Release);
        assert!(slot.publish(HeadPose {
            flags: TRACKING | POSITION_VALID,
            pos_xyz_m: [4., 5., 6.],
            timestamp_ns: 2000,
            ..report
        }));
        assert_eq!(timeline.sample(&slot, 2000, 0, 120).pos_xyz_m, [3.; 3]);
        assert!(!timeline.status().contended);
        slot.0.epoch.store(7, Ordering::Release);
        assert_eq!(
            timeline.sample(&slot, 120_000_000, 0, 120).pos_xyz_m,
            [3.; 3]
        );
        assert!(timeline.status().contended && timeline.status().stale);
        slot.0.epoch.store(8, Ordering::Release);
        let fading = timeline.sample(&slot, 120_000_000, 0, 120);
        assert!(!timeline.status().contended && timeline.status().stale);
        assert!((2.9..3.).contains(&fading.pos_xyz_m[0]));
    }

    #[test]
    fn simultaneous_recenter_requests_never_mix_references_and_reports() {
        let slot = AtomicHeadPoseSlot::new();
        let start = Barrier::new(3);
        let writer = |offset| {
            start.wait();
            for t in (offset..10_000).step_by(2) {
                let v = t as f32;
                slot.publish(HeadPose {
                    quat_xyzw: [1., -1., v, 1.],
                    pos_xyz_m: [v, -v, v + 1.],
                    timestamp_ns: t,
                    flags: TRACKING | POSITION_VALID | RECENTER,
                });
            }
        };
        thread::scope(|scope| {
            scope.spawn(|| writer(1));
            scope.spawn(|| writer(2));
            start.wait();
            let mut render = PoseTimeline::default();
            for _ in 0..10_000 {
                let pose = render.sample(&slot, 0, 0, 120);
                assert_eq!(pose.pos_xyz_m, [0.; 3]);
                assert_close(pose.relative_direction([0., 0., -1.]), [0., 0., -1.]);
            }
        });
    }

    #[test]
    fn concurrent_publishers_cannot_tear_or_rewind_a_pose() {
        fn sample(timestamp_ns: u64) -> HeadPose {
            let x = timestamp_ns as f32;
            let mut q = [0.; 4];
            q[(timestamp_ns % 4) as usize] = 1.;
            HeadPose {
                quat_xyzw: q,
                pos_xyz_m: [x, -x, x + 1.],
                timestamp_ns,
                flags: TRACKING | ((timestamp_ns as u32) & POSITION_VALID),
            }
        }

        let slot = AtomicHeadPoseSlot::new();
        assert!(slot.publish(sample(1)));
        let start = Barrier::new(3);
        let writer = |offset| {
            start.wait();
            let mut latest = None;
            for t in (offset..50_000).step_by(2) {
                if slot.publish(sample(t)) {
                    latest = Some(t);
                }
            }
            latest
        };
        thread::scope(|scope| {
            let even = scope.spawn(|| writer(2));
            let odd = scope.spawn(|| writer(3));
            start.wait();
            let mut last = 1;
            for _ in 0..50_000 {
                if let Some(pose) = slot.try_load() {
                    assert!(pose.timestamp_ns >= last);
                    assert_eq!(pose, sample(pose.timestamp_ns));
                    last = pose.timestamp_ns;
                }
            }
            let latest = even.join().unwrap().max(odd.join().unwrap()).unwrap();
            assert!(latest >= last);
            assert_eq!(slot.try_load(), Some(sample(latest)));
        });
    }
}
