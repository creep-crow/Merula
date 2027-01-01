//! Render-side tracking in QPC nanoseconds. The producer owns the recenter
//! reference. Prediction and dropout transitions belong to each renderer.

use super::{AtomicHeadPoseSlot, FLAGS, HAS_ORIGIN, HeadPose, POSITION_VALID, RECENTER, TRACKING};
use crate::SAMPLE_RATE_HZ;

/// One orientation target per 2.5 ms of audio. A final partial slice is valid.
pub const POSE_STEP_FRAMES: usize = SAMPLE_RATE_HZ as usize / 400;
const STALE_NS: u64 = 100_000_000;
const MAX_PREDICTION_NS: u64 = 15_000_000;
const RELAX_FRAMES: usize = SAMPLE_RATE_HZ as usize / 5;
const REACQUIRE_FRAMES: usize = SAMPLE_RATE_HZ as usize / 20;
// A user recenter is a coordinate-frame change, rather than a tracking
// dropout.  Keep the old rendered orientation as the interpolation source for
// roughly 25 ms so a recenter cannot put a full-step discontinuity on the
// render thread.
const RECENTER_FRAMES: usize = SAMPLE_RATE_HZ as usize / 40;

/// Clock and acquisition diagnostics for the last render slice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoseStatus {
    /// Measured QPC time, never moved forward by prediction.
    pub timestamp_ns: u64,
    /// The most recent tracked measurement is more than 100 ms old.
    pub stale: bool,
    /// The slot remained busy through the bounded read.
    pub contended: bool,
    /// Effective damped extrapolation interval, at most 15 ms.
    pub prediction_ns: u64,
}

#[derive(Default)]
pub struct PoseTimeline {
    latest: HeadPose,
    generation: u32,
    velocity: Velocity,
    rendered: HeadPose,
    fade: Fade,
    status: PoseStatus,
}

impl PoseTimeline {
    /// Clear motion and dropout history. A user-set reference survives a
    /// stream discontinuity because it lives in the independent tracking slot.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn status(&self) -> PoseStatus {
        self.status
    }

    fn hold(&mut self, now: u64, contended: bool) -> HeadPose {
        self.status.contended = contended;
        self.status.stale = self.status.timestamp_ns != 0
            && now.saturating_sub(self.status.timestamp_ns) > STALE_NS;
        self.rendered
    }

    /// Read once per render slice. Pass actual render time and estimated
    /// remaining latency to the slice endpoint in the same QPC domain.
    /// A zero clock or untimed report selects the legacy unpredicted path.
    /// `frames` advances recovery in audio time even if several slices are
    /// computed together, without pretending QPC has advanced.
    #[inline(never)]
    pub fn sample(
        &mut self,
        slot: &AtomicHeadPoseSlot,
        now_qpc_ns: u64,
        lookahead_ns: u64,
        frames: usize,
    ) -> HeadPose {
        if frames == 0 {
            return self.rendered;
        }
        let Some(words) = slot.0.read() else {
            return self.hold(now_qpc_ns, true);
        };
        let mut pose = HeadPose::from_words(words);
        if words[FLAGS] & HAS_ORIGIN != 0 {
            pose = recentered(pose, &words);
        }
        pose.flags &= !RECENTER;
        let generation = (words[FLAGS] >> 32) as u32;
        let timestamp_ns = if pose.flags & TRACKING != 0 {
            pose.timestamp_ns
        } else {
            0
        };
        if now_qpc_ns == 0 || timestamp_ns == 0 {
            *self = Self {
                rendered: pose,
                status: PoseStatus {
                    timestamp_ns,
                    ..Default::default()
                },
                ..Default::default()
            };
            return pose;
        }
        // A producer may publish after the caller reads QPC but before the
        // snapshot. Do not use a sample dated after this read.
        if timestamp_ns > now_qpc_ns {
            return self.hold(now_qpc_ns, false);
        }
        let age = now_qpc_ns - timestamp_ns;
        let stale = age > STALE_NS;
        if generation != self.generation {
            // `generation` changes for both a recenter and a tracking disable.
            // Preserve the rendered sample for a live tracking recenter, while
            // dropping the old finite-difference state so it cannot be applied
            // in the new coordinate frame.
            let had_pose = self.latest.timestamp_ns != 0;
            self.latest = HeadPose::default();
            self.velocity = Velocity::default();
            self.status.prediction_ns = 0;
            self.generation = generation;
            self.fade = if had_pose && pose.flags & TRACKING != 0 {
                Fade::recenter()
            } else {
                Fade::default()
            };
        }
        let resumed = self.latest.timestamp_ns != 0
            && timestamp_ns.saturating_sub(self.latest.timestamp_ns) > STALE_NS;
        if timestamp_ns != self.latest.timestamp_ns {
            self.velocity.update(self.latest, pose);
            self.latest = pose;
        }
        // The renderer may have been paused or contended through a full
        // dropout. Start a fade only when a complete packet is available.
        if stale != self.fade.to_neutral || (!stale && resumed) {
            self.fade = Fade::new(stale);
        }
        let mut prediction_ns = 0;
        if stale {
            pose.quat_xyzw = HeadPose::default().quat_xyzw;
            pose.pos_xyz_m = [0.; 3];
        } else {
            prediction_ns = self.velocity.predict(&mut pose, age, lookahead_ns);
        }
        self.status = PoseStatus {
            timestamp_ns,
            stale,
            prediction_ns,
            contended: false,
        };
        self.rendered = self.fade.apply(self.rendered, pose, frames);
        self.rendered
    }
}

type Quat = [f64; 4];

fn product([x, y, z, w]: Quat, [a, b, c, d]: Quat) -> Quat {
    [
        w * a + x * d + y * c - z * b,
        w * b + y * d + z * a - x * c,
        w * c + z * d + x * b - y * a,
        w * d - x * a - y * b - z * c,
    ]
}

fn conjugate([x, y, z, w]: Quat) -> Quat {
    [-x, -y, -z, w]
}

fn unit(q: Quat) -> Quat {
    // Inputs were validated at publication. Renormalize after f32 rounding.
    let scale = q.iter().map(|x| x * x).sum::<f64>().sqrt().recip();
    q.map(|x| x * scale)
}

fn recentered(mut pose: HeadPose, words: &[u64; 9]) -> HeadPose {
    let origin = |i: usize| f64::from(f32::from_bits((words[i] >> 32) as u32));
    let inverse = conjugate(unit(std::array::from_fn(origin)));
    pose.quat_xyzw = unit(product(inverse, pose.quat_xyzw.map(f64::from))).map(|x| x as f32);
    if pose.flags & POSITION_VALID != 0 {
        // Express the displacement in the same right/front/up axes as q_rel.
        let [x, y, z] = std::array::from_fn(|i| f64::from(pose.pos_xyz_m[i]) - origin(i + 4));
        let v = product(product(inverse, [x, y, z, 0.]), conjugate(inverse));
        pose.pos_xyz_m = std::array::from_fn(|i| v[i] as f32);
        if !pose.valid_position() {
            pose.flags &= !POSITION_VALID;
            pose.pos_xyz_m = [0.; 3];
        }
    }
    pose
}

/// Body-space rotation vector. Magnitude uses the quaternion half-angle.
fn arc(from: [f32; 4], to: [f32; 4]) -> [f64; 3] {
    let mut delta = product(conjugate(from.map(f64::from)), to.map(f64::from));
    // q and -q describe the same pose. Resolve half turns deterministically.
    if delta
        .iter()
        .rev()
        .find(|&&x| x != 0.)
        .is_some_and(|&x| x < 0.)
    {
        delta = delta.map(|x| -x);
    }
    let [x, y, z, w] = delta;
    let r = (x * x + y * y + z * z).sqrt();
    if r == 0. {
        return [0.; 3];
    }
    let scale = r.atan2(w) / r;
    [x, y, z].map(|v| v * scale)
}

fn advance(from: [f32; 4], [x, y, z]: [f64; 3], t: f64) -> [f32; 4] {
    let r = (x * x + y * y + z * z).sqrt();
    if r == 0. || t == 0. {
        return from;
    }
    let (s, c) = (r * t).sin_cos();
    let k = s / r;
    unit(product(from.map(f64::from), [x * k, y * k, z * k, c])).map(|v| v as f32)
}

#[derive(Default)]
struct Velocity {
    value: [f64; 3],
    initialized: bool,
}

impl Velocity {
    fn update(&mut self, old: HeadPose, new: HeadPose) {
        let dt = new.timestamp_ns.saturating_sub(old.timestamp_ns);
        // Ignore burst duplicates and long gaps when inferring speed. The
        // measured orientation itself is always accepted, even at rest.
        if old.timestamp_ns == 0 || !(500_000..=25_000_000).contains(&dt) {
            self.value = [0.; 3];
            self.initialized = false;
            return;
        }
        let measured = arc(old.quat_xyzw, new.quat_xyzw).map(|x| x * 1e9 / dt as f64);
        // A sensor jump beyond 540 deg/s is not evidence for extrapolation.
        // `arc` returns quaternion half-angle radians, so 540 deg/s full angle
        // is 1.5 * PI half-angle rad/s. This is also the maximum angular speed
        // represented by the prediction horizon, so a 15 ms endpoint cannot
        // overshoot a sudden stop by more than the documented device margin.
        const MAX_SPEED: f64 = 1.5 * std::f64::consts::PI;
        // Allow small f32 quaternion quantization error at 540.0 deg/s across
        // 500_000..=25_000_000 ns intervals while still rejecting jumps above it.
        const MAX_MEASURED_SPEED: f64 = MAX_SPEED + 1e-3;
        if measured.iter().map(|x| x * x).sum::<f64>() > MAX_MEASURED_SPEED * MAX_MEASURED_SPEED {
            self.value = [0.; 3];
            self.initialized = false;
            return;
        }
        if !self.initialized {
            self.value = measured;
            self.initialized = true;
        } else if measured == [0.; 3] {
            // A timestamped duplicate is an explicit stop report. Do not
            // carry a two-sample velocity through it, which was the source of
            // the 15 ms sudden-stop overshoot.
            self.value = [0.; 3];
        } else if self
            .value
            .iter()
            .zip(measured)
            .map(|(a, b)| a * b)
            .sum::<f64>()
            < 0.
        {
            // A sharp direction reversal resets velocity immediately so stale
            // momentum cannot extrapolate in the wrong direction.
            self.value = measured;
        } else {
            // Alpha-beta velocity update. The first valid report above seeds
            // the estimate exactly, and subsequent reports reject one-sample
            // sensor noise without lagging a steady rotation.
            const ALPHA: f64 = 0.75;
            self.value =
                std::array::from_fn(|i| self.value[i] + ALPHA * (measured[i] - self.value[i]));
        }
        let norm = self.value.iter().map(|x| x * x).sum::<f64>().sqrt();
        if norm > MAX_SPEED {
            self.value = self.value.map(|x| x * MAX_SPEED / norm);
        }
    }

    fn predict(&self, pose: &mut HeadPose, age: u64, lookahead: u64) -> u64 {
        if !self.initialized || self.value == [0.; 3] {
            return 0;
        }
        let horizon = age.saturating_add(lookahead).min(MAX_PREDICTION_NS);
        // Integrate decaying velocity (25 ms time constant). As reports
        // stop, fade the predicted offset back to the last measurement.
        let confidence = 1. - age.saturating_sub(MAX_PREDICTION_NS) as f64 / 25e6;
        let ns = (-25e6 * (-(horizon as f64) / 25e6).exp_m1() * confidence.max(0.)).round() as u64;
        pose.quat_xyzw = advance(pose.quat_xyzw, self.value, ns as f64 * 1e-9);
        ns
    }
}

#[derive(Default)]
struct Fade {
    elapsed: usize,
    frames: usize,
    to_neutral: bool,
}
impl Fade {
    fn new(to_neutral: bool) -> Self {
        Self {
            elapsed: 0,
            frames: if to_neutral {
                RELAX_FRAMES
            } else {
                REACQUIRE_FRAMES
            },
            to_neutral,
        }
    }

    fn recenter() -> Self {
        Self {
            elapsed: 0,
            frames: RECENTER_FRAMES,
            to_neutral: false,
        }
    }

    fn apply(&mut self, previous: HeadPose, mut target: HeadPose, frames: usize) -> HeadPose {
        let old_elapsed = self.elapsed;
        self.elapsed = self.elapsed.saturating_add(frames).min(self.frames);
        if self.elapsed == self.frames {
            return target;
        }
        let old_u = old_elapsed as f64 / self.frames as f64;
        let new_u = self.elapsed as f64 / self.frames as f64;
        let w0 = old_u * old_u * (3. - 2. * old_u);
        let w1 = new_u * new_u * (3. - 2. * new_u);
        // Retarget from the rendered pose on each slice. This preserves the
        // global smoothstep curve for a static target and prevents a fresh
        // quaternion across ±180° from jumping to the opposite hemisphere.
        let t = (w1 - w0) / (1. - w0).max(f64::EPSILON);
        let from = previous.quat_xyzw;
        target.quat_xyzw = advance(from, arc(from, target.quat_xyzw), t);
        let position = |p: HeadPose| {
            if p.flags & POSITION_VALID != 0 {
                p.pos_xyz_m
            } else {
                [0.; 3]
            }
        };
        let a = position(previous);
        let b = position(target);
        target.pos_xyz_m =
            std::array::from_fn(|i| (f64::from(a[i]) * (1. - t) + f64::from(b[i]) * t) as f32);
        target.flags |= previous.flags & POSITION_VALID;
        target
    }
}
