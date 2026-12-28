//! Real-time, allocation-free head pose conditioning:
//! - RECENTER bit 2 latching (`q_rel = q_zero* * q_cur`)
//! - Damped angular-velocity feedforward prediction hard-capped at 15 ms
//! - Sample-clock stale-packet timeout detection (zero OS clock I/O on RT path)
//! - Bounded-rate SLERP return-to-center recovery (no 10 ms whip-back)

use crate::{HeadPose, POSITION_VALID, RECENTER, SAMPLE_RATE_HZ, TRACKING};

type Quat = [f64; 4];

const IDENTITY: Quat = [0., 0., 0., 1.];

/// Hard cap on feedforward prediction lead time (15 ms, ARCHITECTURE.md §4.3).
pub const MAX_PREDICTION_S: f64 = 0.015;
/// Default device buffer + transport lead estimate (10 ms, capped <= 15 ms).
pub const DEFAULT_LEAD_S: f64 = 0.010;
/// Default stale-packet timeout for timed poses (250 ms at 48 kHz = 12,000 frames).
pub const DEFAULT_STALE_TIMEOUT_FRAMES: usize = (SAMPLE_RATE_HZ as usize) / 4;

/// Valid sensor interval bounds for angular-velocity estimation (0.2 ms .. 100 ms).
const MIN_DT_S: f64 = 0.000_2;
const MAX_DT_S: f64 = 0.100;
/// Angular-velocity EMA time constant (8 ms).
const OMEGA_TAU_S: f64 = 0.008;
/// Soft angular-speed gate below which feedforward velocity is zeroed to guarantee
/// zero jitter at rest. Never applied to the orientation itself (zero deadzone).
const REST_SPEED_LO: f64 = 0.02;
const REST_SPEED_HI: f64 = 0.06;
/// Physically plausible human head turn speed clamp (rad/s).
const MAX_OMEGA_RAD_S: f64 = 12.0;
/// Smooth return-to-center decay time constant and bounded angular speed limit.
const RETURN_TAU_S: f64 = 0.25;
const MAX_RETURN_RAD_S: f64 = 1.5;
const MIN_RETURN_RAD_S: f64 = 0.05;
const SETTLE_ANGLE_RAD: f64 = 1e-4;

#[inline]
fn normalize(q: Quat) -> Option<Quat> {
    let norm_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if !norm_sq.is_finite() || norm_sq < 1e-12 {
        return None;
    }
    let inv = norm_sq.sqrt().recip();
    Some([q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv])
}

#[inline]
fn canonical(q: Quat) -> Quat {
    if q.iter().rev().find(|&&v| v != 0.).is_some_and(|&v| v < 0.) {
        [-q[0], -q[1], -q[2], -q[3]]
    } else {
        q
    }
}

#[inline]
fn conj([x, y, z, w]: Quat) -> Quat {
    [-x, -y, -z, w]
}

#[inline]
fn mul([x, y, z, w]: Quat, [a, b, c, d]: Quat) -> Quat {
    [
        w * a + x * d + y * c - z * b,
        w * b + y * d + z * a - x * c,
        w * c + z * d + x * b - y * a,
        w * d - x * a - y * b - z * c,
    ]
}

/// Extract shortest-arc rotation vector `axis * angle` (rad) from unit quaternion.
#[inline]
fn quat_to_rotvec(q: Quat) -> [f64; 3] {
    let q = canonical(q);
    let r = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt();
    if r < 1e-9 {
        [2. * q[0], 2. * q[1], 2. * q[2]]
    } else {
        let angle = 2. * r.atan2(q[3]);
        let s = angle / r;
        [q[0] * s, q[1] * s, q[2] * s]
    }
}

/// Construct unit quaternion from rotation vector `axis * angle` (rad).
#[inline]
fn rotvec_to_quat(v: [f64; 3]) -> Quat {
    let angle = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if angle < 1e-9 {
        let half = 0.5;
        let q = [v[0] * half, v[1] * half, v[2] * half, 1.];
        normalize(q).unwrap_or(IDENTITY)
    } else {
        let (s, c) = (0.5 * angle).sin_cos();
        let k = s / angle;
        [v[0] * k, v[1] * k, v[2] * k, c]
    }
}

/// Shortest-arc angular distance (rad) between two unit quaternions.
#[inline]
pub fn angular_distance_rad(a: [f32; 4], b: [f32; 4]) -> f64 {
    let a = normalize(a.map(f64::from)).unwrap_or(IDENTITY);
    let b = normalize(b.map(f64::from)).unwrap_or(IDENTITY);
    let d = canonical(mul(conj(a), b));
    let r = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    2. * r.atan2(d[3].abs())
}

/// Shortest-arc SLERP from `from` to `to` at fraction `t` in `[0, 1]`.
fn slerp_frac(from: Quat, to: Quat, t: f64) -> Quat {
    let dq = canonical(mul(conj(from), to));
    let r = (dq[0] * dq[0] + dq[1] * dq[1] + dq[2] * dq[2]).sqrt();
    let angle = 2. * r.atan2(dq[3]);
    if angle < 1e-12 || r < 1e-12 {
        return to;
    }
    let half = 0.5 * angle * t.clamp(0., 1.);
    let (s, c) = half.sin_cos();
    let k = s / r;
    let step_q = [dq[0] * k, dq[1] * k, dq[2] * k, c];
    normalize(mul(from, step_q)).map(canonical).unwrap_or(to)
}

/// Move `from` toward `to` along the shortest geodesic arc by at most `max_step` rad.
fn slerp_step(from: Quat, to: Quat, max_step: f64) -> (Quat, f64) {
    let dq = canonical(mul(conj(from), to));
    let r = (dq[0] * dq[0] + dq[1] * dq[1] + dq[2] * dq[2]).sqrt();
    let angle = 2. * r.atan2(dq[3]);
    if angle <= max_step || r < 1e-12 {
        return (to, 0.);
    }
    let frac = (max_step / angle).clamp(0., 1.);
    let half = 0.5 * angle * frac;
    let (s, c) = half.sin_cos();
    let k = s / r;
    let step_q = [dq[0] * k, dq[1] * k, dq[2] * k, c];
    let next = normalize(mul(from, step_q)).unwrap_or(to);
    (canonical(next), angle - max_step)
}

#[inline]
fn to_f32_quat(q: Quat) -> [f32; 4] {
    [q[0] as f32, q[1] as f32, q[2] as f32, q[3] as f32]
}

/// Audio-thread pose conditioner with zero heap allocations and zero clock I/O.
#[derive(Clone, Debug)]
pub struct PoseTracker {
    /// Latched reference orientation from `RECENTER` bit 2.
    q_zero: Quat,
    /// Last raw sensor pose loaded from `AtomicHeadPoseSlot`.
    last_raw: HeadPose,
    /// Previous relative orientation used to estimate angular velocity.
    prev_rel: Quat,
    has_prev_rel: bool,
    /// Smoothed body-frame angular velocity (rad/s).
    omega: [f64; 3],
    /// Reversal damping gain in `[0, 1]`, recovers smoothly after a direction flip.
    reversal_gain: f64,
    /// Current effective head-to-world orientation emitted to DSP paths.
    q_output: Quat,
    /// Current effective translation (m) in tracker world axes.
    pos_output: [f32; 3],
    pos_valid: bool,
    /// Timestamp of the last fresh timed sample consumed.
    last_timestamp_ns: u64,
    /// Audio-clock frames elapsed since the last fresh timed sample.
    frames_since_update: usize,
    /// True once tracking has been active and has not yet settled back to identity.
    active: bool,
    /// True while smoothly decaying back to center (timeout or TRACKING cleared).
    returning: bool,
    /// True when timed pose packets exceeded `stale_timeout_frames`.
    stale: bool,
    /// Configured prediction lead time (seconds), always clamped to `MAX_PREDICTION_S`.
    lead_s: f64,
    /// Configured stale-packet timeout in 48 kHz frames.
    stale_timeout_frames: usize,
    /// Smooth sub-block interpolation endpoints for block-rate untimed poses.
    interp_from: Quat,
    interp_to: Quat,
    interp_step: usize,
    interp_total: usize,
}

impl Default for PoseTracker {
    fn default() -> Self {
        Self::new(0., DEFAULT_STALE_TIMEOUT_FRAMES)
    }
}

impl PoseTracker {
    pub fn new(lead_s: f64, stale_timeout_frames: usize) -> Self {
        Self {
            q_zero: IDENTITY,
            last_raw: HeadPose::default(),
            prev_rel: IDENTITY,
            has_prev_rel: false,
            omega: [0.; 3],
            reversal_gain: 1.,
            q_output: IDENTITY,
            pos_output: [0.; 3],
            pos_valid: false,
            last_timestamp_ns: 0,
            frames_since_update: 0,
            active: false,
            returning: false,
            stale: false,
            lead_s: if lead_s.is_finite() {
                lead_s.clamp(0., MAX_PREDICTION_S)
            } else {
                0.
            },
            stale_timeout_frames: stale_timeout_frames.max(1),
            interp_from: IDENTITY,
            interp_to: IDENTITY,
            interp_step: 0,
            interp_total: 0,
        }
    }

    /// Hard reset (used on `BinauralEngine::reset` / stream discontinuity).
    pub fn reset(&mut self) {
        self.q_zero = IDENTITY;
        self.last_raw = HeadPose::default();
        self.prev_rel = IDENTITY;
        self.has_prev_rel = false;
        self.omega = [0.; 3];
        self.reversal_gain = 1.;
        self.q_output = IDENTITY;
        self.pos_output = [0.; 3];
        self.pos_valid = false;
        self.last_timestamp_ns = 0;
        self.frames_since_update = 0;
        self.active = false;
        self.returning = false;
        self.stale = false;
        self.interp_from = IDENTITY;
        self.interp_to = IDENTITY;
        self.interp_step = 0;
        self.interp_total = 0;
    }

    pub fn is_stale(&self) -> bool {
        self.stale
    }

    pub fn is_returning(&self) -> bool {
        self.returning
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn lead_s(&self) -> f64 {
        self.lead_s
    }

    /// Configure feedforward prediction lead time from device buffer estimates,
    /// hard-capped at `MAX_PREDICTION_S` (15 ms).
    pub fn set_lead_s(&mut self, lead_s: f64) {
        self.lead_s = if lead_s.is_finite() {
            lead_s.clamp(0., MAX_PREDICTION_S)
        } else {
            0.
        };
    }

    /// Configure stale-packet timeout in 48 kHz audio frames.
    pub fn set_stale_timeout_frames(&mut self, frames: usize) {
        self.stale_timeout_frames = frames.max(1);
    }

    /// Consumed QPC timestamp for metrics reporting. Zero when inactive or untimed.
    pub fn pose_timestamp_ns(&self) -> u64 {
        if self.active || self.stale {
            self.last_timestamp_ns
        } else {
            0
        }
    }

    /// Advance the pose tracker by `frames` audio samples (e.g., 120 frames = 2.5 ms).
    pub fn step(&mut self, loaded: Option<HeadPose>, frames: usize) -> HeadPose {
        self.step_subblock(loaded, frames, 0, 1)
    }

    /// Advance the pose tracker for sub-block `sub_index` of `sub_count` within a render block.
    /// Timed (400 Hz) poses and mid-block pose updates apply immediately on the current 2.5 ms
    /// sub-block; a single untimed pose updated at block start (`sub_index == 0`) glides smoothly
    /// across the `sub_count` sub-blocks so block-rate untimed producers keep uniform angular speed.
    pub fn step_subblock(
        &mut self,
        loaded: Option<HeadPose>,
        frames: usize,
        sub_index: usize,
        sub_count: usize,
    ) -> HeadPose {
        let prev_raw = self.last_raw;
        let raw = loaded.unwrap_or(self.last_raw);
        self.last_raw = raw;
        let dt_audio = frames as f64 / f64::from(SAMPLE_RATE_HZ);

        if raw.flags & TRACKING == 0 {
            self.stale = false;
            self.has_prev_rel = false;
            self.omega = [0.; 3];
            self.reversal_gain = 1.;
            self.last_timestamp_ns = 0;
            self.frames_since_update = 0;
            self.interp_total = 0;
            if !self.active {
                return HeadPose::default();
            }
            self.returning = true;
            return self.decay_to_center(dt_audio);
        }

        let Some(q_cur) = normalize(raw.quat_xyzw.map(f64::from)).map(canonical) else {
            // Malformed quaternion leaves the current effective pose intact.
            return self.emit_active();
        };

        let is_timed = raw.timestamp_ns != 0;
        let new_timed_sample = is_timed && raw.timestamp_ns != self.last_timestamp_ns;

        if is_timed {
            if new_timed_sample {
                let prev_ts = self.last_timestamp_ns;
                self.last_timestamp_ns = raw.timestamp_ns;
                self.frames_since_update = 0;
                self.stale = false;
                self.returning = false;

                if raw.flags & RECENTER != 0 {
                    self.q_zero = q_cur;
                    self.has_prev_rel = false;
                    self.omega = [0.; 3];
                    self.reversal_gain = 1.;
                }
                let q_rel = canonical(mul(conj(self.q_zero), q_cur));
                let dt_s = if prev_ts != 0 && raw.timestamp_ns > prev_ts {
                    (raw.timestamp_ns - prev_ts) as f64 * 1e-9
                } else {
                    0.
                };
                if dt_s > 0. && self.has_prev_rel {
                    self.update_velocity(q_rel, dt_s);
                } else {
                    self.omega = [0.; 3];
                    self.reversal_gain = 1.;
                }
                self.prev_rel = q_rel;
                self.has_prev_rel = true;
                let target = self.predict(q_rel, self.lead_s);
                // If a slower-than-400Hz timed producer updates once per 480-frame block
                // at sub-block 0 with zero prediction lead, glide smoothly across the
                // sub-blocks instead of compressing a 10 ms step into 2.5 ms.
                if self.active
                    && sub_count > 1
                    && sub_index == 0
                    && self.lead_s == 0.
                    && dt_s > 1.5 * dt_audio
                {
                    self.interp_from = self.q_output;
                    self.interp_to = target;
                    self.interp_step = 1;
                    self.interp_total = sub_count;
                    self.q_output =
                        slerp_frac(self.interp_from, self.interp_to, 1. / sub_count as f64);
                } else {
                    self.interp_total = 0;
                    self.q_output = target;
                }
            } else {
                // Same timed sample held across sub-blocks or waiting for next packet.
                self.frames_since_update = self.frames_since_update.saturating_add(frames);
                if self.frames_since_update >= self.stale_timeout_frames {
                    self.stale = true;
                    self.returning = true;
                    self.omega = [0.; 3];
                    self.reversal_gain = 1.;
                    self.interp_total = 0;
                    return self.decay_to_center(dt_audio);
                }
                if self.interp_total > 0 && self.interp_step < self.interp_total {
                    self.interp_step += 1;
                    let t = self.interp_step as f64 / self.interp_total as f64;
                    self.q_output = if self.interp_step >= self.interp_total {
                        self.interp_total = 0;
                        self.interp_to
                    } else {
                        slerp_frac(self.interp_from, self.interp_to, t)
                    };
                } else if self.has_prev_rel && self.lead_s > 0. {
                    // Advance within the sub-block using damped velocity, still hard-capped <= 15 ms.
                    let extra_s = self.frames_since_update as f64 / f64::from(SAMPLE_RATE_HZ);
                    let decay = (-extra_s / OMEGA_TAU_S).exp();
                    let lead = (self.lead_s + extra_s * decay).min(MAX_PREDICTION_S);
                    self.q_output = self.predict(self.prev_rel, lead);
                }
            }
        } else {
            // Untimed pose (timestamp_ns == 0): apply RECENTER bit 2, zero prediction,
            // and never time out static offline test poses.
            self.stale = false;
            self.returning = false;
            self.frames_since_update = 0;
            self.last_timestamp_ns = 0;
            self.omega = [0.; 3];
            self.reversal_gain = 1.;
            if raw.flags & RECENTER != 0 {
                self.q_zero = q_cur;
            }
            let q_rel = canonical(mul(conj(self.q_zero), q_cur));
            let changed = raw.quat_xyzw != prev_raw.quat_xyzw || raw.flags != prev_raw.flags;
            if !self.active || sub_count <= 1 || (sub_index > 0 && changed) {
                // First active pose, single-block mode, or explicit mid-block update: apply now.
                self.interp_total = 0;
                self.q_output = q_rel;
            } else if sub_index == 0 && changed {
                // Block-rate untimed update: distribute SLERP evenly across the block's sub-blocks.
                self.interp_from = self.q_output;
                self.interp_to = q_rel;
                self.interp_step = 1;
                self.interp_total = sub_count;
                self.q_output = slerp_frac(self.interp_from, self.interp_to, 1. / sub_count as f64);
            } else if self.interp_total > 0 && self.interp_step < self.interp_total {
                self.interp_step += 1;
                let t = self.interp_step as f64 / self.interp_total as f64;
                self.q_output = if self.interp_step >= self.interp_total {
                    self.interp_total = 0;
                    self.interp_to
                } else {
                    slerp_frac(self.interp_from, self.interp_to, t)
                };
            } else {
                self.q_output = q_rel;
            }
            self.prev_rel = self.q_output;
            self.has_prev_rel = true;
        }

        self.active = true;
        self.pos_valid = raw.flags & POSITION_VALID != 0;
        self.pos_output = if self.pos_valid {
            raw.pos_xyz_m
        } else {
            [0.; 3]
        };
        self.emit_active()
    }

    fn update_velocity(&mut self, q_rel: Quat, dt_s: f64) {
        if !(MIN_DT_S..=MAX_DT_S).contains(&dt_s) {
            self.omega = [0.; 3];
            self.reversal_gain = 1.;
            return;
        }
        let dq = canonical(mul(conj(self.prev_rel), q_rel));
        let rot = quat_to_rotvec(dq);
        let mut raw_omega = [rot[0] / dt_s, rot[1] / dt_s, rot[2] / dt_s];
        let raw_speed = (raw_omega[0] * raw_omega[0]
            + raw_omega[1] * raw_omega[1]
            + raw_omega[2] * raw_omega[2])
            .sqrt();
        if raw_speed > MAX_OMEGA_RAD_S {
            let scale = MAX_OMEGA_RAD_S / raw_speed;
            raw_omega = raw_omega.map(|v| v * scale);
        }

        // Detect direction reversal and strongly damp angular velocity & lead gain
        // to prevent overshoot when head rotation reverses.
        let dot = raw_omega[0] * self.omega[0]
            + raw_omega[1] * self.omega[1]
            + raw_omega[2] * self.omega[2];
        if dot < 0. {
            self.omega = raw_omega.map(|v| v * 0.25);
            self.reversal_gain = 0.25;
            return;
        }

        let alpha = 1. - (-dt_s / OMEGA_TAU_S).exp();
        for (omega, &raw) in self.omega.iter_mut().zip(raw_omega.iter()) {
            *omega += alpha * (raw - *omega);
        }
        // Recover reversal gain smoothly over ~20 ms when motion is consistent.
        let rec_alpha = 1. - (-dt_s / 0.020).exp();
        self.reversal_gain += rec_alpha * (1. - self.reversal_gain);
    }

    fn predict(&self, q_rel: Quat, lead_s: f64) -> Quat {
        let horizon = lead_s.clamp(0., MAX_PREDICTION_S) * self.reversal_gain;
        if horizon <= 0. {
            return q_rel;
        }
        let speed = (self.omega[0] * self.omega[0]
            + self.omega[1] * self.omega[1]
            + self.omega[2] * self.omega[2])
            .sqrt();
        // Smooth rest gate on angular velocity only (zero orientation deadzone).
        if speed <= REST_SPEED_LO {
            return q_rel;
        }
        let gate = if speed >= REST_SPEED_HI {
            1.
        } else {
            let t = (speed - REST_SPEED_LO) / (REST_SPEED_HI - REST_SPEED_LO);
            t * t * (3. - 2. * t)
        };
        let eff_dt = horizon * gate;
        let delta = rotvec_to_quat([
            self.omega[0] * eff_dt,
            self.omega[1] * eff_dt,
            self.omega[2] * eff_dt,
        ]);
        normalize(mul(q_rel, delta)).map(canonical).unwrap_or(q_rel)
    }

    fn decay_to_center(&mut self, dt_audio: f64) -> HeadPose {
        let angle = angular_distance_rad(to_f32_quat(self.q_output), [0., 0., 0., 1.]);
        if angle <= SETTLE_ANGLE_RAD {
            self.q_output = IDENTITY;
            self.pos_output = [0.; 3];
            self.pos_valid = false;
            self.active = false;
            self.returning = false;
            return HeadPose::default();
        }
        let exp_step = angle * (1. - (-dt_audio / RETURN_TAU_S).exp());
        let max_step = MAX_RETURN_RAD_S * dt_audio;
        let min_step = MIN_RETURN_RAD_S * dt_audio;
        let step = exp_step.min(max_step).max(min_step);
        let (next, rem) = slerp_step(self.q_output, IDENTITY, step);
        self.q_output = next;
        let pos_decay = (-dt_audio / RETURN_TAU_S).exp() as f32;
        self.pos_output = self.pos_output.map(|v| v * pos_decay);
        if rem <= SETTLE_ANGLE_RAD {
            self.q_output = IDENTITY;
            self.pos_output = [0.; 3];
            self.pos_valid = false;
            self.active = false;
            self.returning = false;
            return HeadPose::default();
        }
        self.emit_active()
    }

    fn emit_active(&self) -> HeadPose {
        HeadPose {
            quat_xyzw: to_f32_quat(self.q_output),
            pos_xyz_m: self.pos_output,
            timestamp_ns: self.last_timestamp_ns,
            flags: TRACKING | if self.pos_valid { POSITION_VALID } else { 0 },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaw_quat(deg: f64) -> [f32; 4] {
        let (s, c) = (0.5 * deg.to_radians()).sin_cos();
        [0., 0., s as f32, c as f32]
    }

    #[test]
    fn recenter_bit2_latches_q_zero_and_computes_relative_orientation() {
        let mut tracker = PoseTracker::default();
        // User sits 30 deg left and pulses RECENTER (bit 2).
        let p0 = HeadPose {
            quat_xyzw: yaw_quat(30.),
            flags: TRACKING | RECENTER,
            ..Default::default()
        };
        let out0 = tracker.step(Some(p0), 120);
        assert!(angular_distance_rad(out0.quat_xyzw, [0., 0., 0., 1.]) < 1e-6);

        // User turns to 45 deg left (+15 deg relative to recentered zero).
        let p1 = HeadPose {
            quat_xyzw: yaw_quat(45.),
            flags: TRACKING,
            ..Default::default()
        };
        let out1 = tracker.step(Some(p1), 120);
        assert!(angular_distance_rad(out1.quat_xyzw, yaw_quat(15.)) < 1e-5);
    }

    #[test]
    fn prediction_is_hard_capped_at_15ms_and_has_zero_jitter_at_rest() {
        // Requesting 50 ms lead must clamp to 15 ms.
        let mut tracker = PoseTracker::new(0.050, DEFAULT_STALE_TIMEOUT_FRAMES);
        assert_eq!(tracker.lead_s(), MAX_PREDICTION_S);

        // Constant 200 deg/s yaw at 400 Hz (2.5 ms step = 0.5 deg/sample).
        let rate_deg_s = 200.0;
        let dt_ns = 2_500_000u64;
        let mut last_out = HeadPose::default();
        let mut last_deg = 0.0;
        for i in 1..=40 {
            last_deg = rate_deg_s * (i as f64 * 0.0025);
            let p = HeadPose {
                quat_xyzw: yaw_quat(last_deg),
                timestamp_ns: i * dt_ns,
                flags: TRACKING,
                ..Default::default()
            };
            last_out = tracker.step(Some(p), 120);
        }
        // Lead should be > 0 and strictly <= 15 ms * 200 deg/s = 3.0 deg.
        let lead_deg = angular_distance_rad(last_out.quat_xyzw, yaw_quat(last_deg)).to_degrees();
        assert!(
            lead_deg > 1.5 && lead_deg <= 3.0 + 1e-3,
            "expected lead in (1.5, 3.0] deg, got {lead_deg}"
        );

        // At rest (stationary timed poses), prediction produces zero jitter.
        let mut rest = PoseTracker::default();
        let static_q = yaw_quat(22.5);
        for i in 1..=20 {
            let p = HeadPose {
                quat_xyzw: static_q,
                timestamp_ns: i * dt_ns,
                flags: TRACKING,
                ..Default::default()
            };
            let out = rest.step(Some(p), 120);
            assert!(angular_distance_rad(out.quat_xyzw, static_q) < 1e-6);
        }
    }

    #[test]
    fn reversal_damping_bounds_overshoot() {
        let mut tracker = PoseTracker::new(MAX_PREDICTION_S, DEFAULT_STALE_TIMEOUT_FRAMES);
        let dt_ns = 2_500_000u64;
        // Ramp up at +300 deg/s for 20 samples (50 ms -> 15 deg).
        for i in 1..=20 {
            let deg = 300.0 * (i as f64 * 0.0025);
            tracker.step(
                Some(HeadPose {
                    quat_xyzw: yaw_quat(deg),
                    timestamp_ns: i * dt_ns,
                    flags: TRACKING,
                    ..Default::default()
                }),
                120,
            );
        }
        // Immediately reverse direction at -300 deg/s.
        let rev = tracker.step(
            Some(HeadPose {
                quat_xyzw: yaw_quat(14.25),
                timestamp_ns: 21 * dt_ns,
                flags: TRACKING,
                ..Default::default()
            }),
            120,
        );
        // Must not overshoot beyond the peak (15 deg) in the old +direction.
        let signed_deg = 2.0
            * f64::from(rev.quat_xyzw[2])
                .atan2(f64::from(rev.quat_xyzw[3]))
                .to_degrees();
        assert!(
            signed_deg <= 14.5,
            "reversal overshot past peak: got {signed_deg} deg"
        );
    }

    #[test]
    fn clearing_tracking_and_timeout_return_smoothly_without_10ms_whipback() {
        let mut tracker = PoseTracker::new(0.010, 480 * 10); // 100 ms timeout
        let start_q = yaw_quat(90.);
        let out = tracker.step(
            Some(HeadPose {
                quat_xyzw: start_q,
                timestamp_ns: 1_000_000,
                flags: TRACKING,
                ..Default::default()
            }),
            120,
        );
        assert!(angular_distance_rad(out.quat_xyzw, start_q) < 1e-5);

        // Clear TRACKING bit 0: over one 10 ms block (4x120 frames), angle must
        // change smoothly (< 2 deg), NOT snap 90 deg to identity.
        let mut prev = out.quat_xyzw;
        let mut total_10ms_deg = 0.;
        for _ in 0..4 {
            let step = tracker.step(Some(HeadPose::default()), 120);
            assert!(tracker.is_returning());
            let d = angular_distance_rad(prev, step.quat_xyzw).to_degrees();
            assert!(d > 0.01 && d < 0.5, "unexpected sub-block step {d} deg");
            total_10ms_deg += d;
            prev = step.quat_xyzw;
        }
        assert!(
            total_10ms_deg < 2.0,
            "10 ms whip-back detected: {total_10ms_deg} deg"
        );

        // Eventually converges cleanly to identity.
        let mut settled = false;
        for _ in 0..800 {
            let step = tracker.step(Some(HeadPose::default()), 120);
            if step.flags & TRACKING == 0 {
                assert_eq!(step.quat_xyzw, [0., 0., 0., 1.]);
                settled = true;
                break;
            }
        }
        assert!(settled, "did not settle to identity");
    }
}
