//! Deterministic render-clock replay. No device, sleep or wall clock is used.
use nsp_binaural::{AtomicHeadPoseSlot, HeadPose, POSE_STEP_FRAMES, PoseStatus, PoseTimeline};

#[path = "support/scene_harness.rs"]
mod scene_harness;
use scene_harness::yaw_deg_at as yaw;

const START: u64 = 10_000_000_000;
const STEP: u64 = 2_500_000;

fn bearing(pose: HeadPose) -> f64 {
    let [x, _, z] = pose.relative_direction([0., 0., -1.]);
    x.atan2(-z).to_degrees()
}

fn check_yaw(pose: HeadPose, expected: f64) {
    let degrees = bearing(pose);
    let difference = (degrees - expected + 180.).rem_euclid(360.) - 180.;
    assert!(difference.abs() < 0.0001, "{degrees} vs {expected}");
    let norm = pose.quat_xyzw.iter().map(|x| x * x).sum::<f32>();
    assert!((norm - 1.).abs() < 3e-7, "{norm}");
}

#[test]
fn recenter_latches_the_pulsed_frame_before_the_reader_can_see_it() {
    let slot = AtomicHeadPoseSlot::new();
    let mut timeline = PoseTimeline::default();
    let origin = HeadPose {
        pos_xyz_m: [1., 2., 3.],
        flags: 7,
        ..yaw(90., START)
    };
    let current = HeadPose {
        quat_xyzw: [0.5, -0.5, 0.5, 0.5],
        pos_xyz_m: [2.5, 1., 4.],
        timestamp_ns: START + STEP,
        flags: 3,
    };
    assert!(slot.publish(origin));
    assert!(slot.publish(current));
    assert!(!slot.publish(origin)); // A rejected pulse cannot replace the anchor.
    assert_eq!(slot.try_load(), Some(current));

    // Independent geometric reference: turn a point by +90° in right/front/up
    // space, then add the origin. Windows points use right/up/back axes.
    for now in [START + STEP, 0] {
        let rendered = timeline.sample(&slot, now, 0, POSE_STEP_FRAMES);
        assert_eq!(rendered.flags, 3);
        for p in [[2., -3., 4.], [0., 0., -1.], [-1., 0., 1.]] {
            let [x, y, z] = p;
            let reference = current.relative([z + 1., y + 3., -x - 2.]);
            for (got, want) in rendered.relative(p).into_iter().zip(reference) {
                assert!((got - want).abs() < 1e-6, "{got} vs {want}");
            }
        }
        timeline.reset();
        assert_eq!(timeline.status(), PoseStatus::default());
    }

    // A second pulse replaces the first rather than compounding offsets.
    assert!(slot.publish(HeadPose {
        flags: 7,
        ..current
    }));
    let centered = timeline.sample(&slot, START + STEP, 0, 120);
    check_yaw(centered, 0.);
    assert_eq!(centered.pos_xyz_m, [0.; 3]);
    assert!(slot.publish(HeadPose::default()));
    assert!(slot.publish(current));
    // Clearing an active recenter anchor transitions smoothly over 25 ms
    // (10 x 120 frames) rather than stepping discontinuously in one slice.
    let first = timeline.sample(&slot, START + STEP, 0, 120);
    assert_ne!(first, current);
    let mut settled = first;
    for _ in 1..10 {
        settled = timeline.sample(&slot, START + STEP, 0, 120);
    }
    assert_eq!(settled, current);
}

#[test]
fn replay_400_hz_short_arc_sign_changes_and_prediction_cap() {
    let slot = AtomicHeadPoseSlot::new();
    let mut timeline = PoseTimeline::default();
    assert_eq!(POSE_STEP_FRAMES, 120);
    // 0.125 degree per report, crossing ±180 degrees within a 480-frame block.
    for i in 0..4 {
        let now = START + i * STEP;
        let angle = 179.875 + i as f64 * 0.125;
        let mut packet = yaw(angle, now);
        if i % 2 != 0 {
            packet.quat_xyzw = packet.quat_xyzw.map(|x| -x);
        }
        assert!(slot.publish(packet));
        let rendered = timeline.sample(&slot, now, u64::MAX, POSE_STEP_FRAMES);
        let status = timeline.status();
        assert_eq!(status.timestamp_ns, now);
        assert_eq!(rendered.timestamp_ns, now);
        assert!(!status.stale && !status.contended);
        assert!(status.prediction_ns <= 15_000_000);
        let horizon = if i == 0 {
            0.
        } else {
            0.025 * (1. - (-0.015_f64 / 0.025).exp())
        };
        assert!((status.prediction_ns as f64 * 1e-9 - horizon).abs() < 1e-9);
        check_yaw(rendered, angle + 50. * horizon);
    }
    let now = START + STEP * 4;
    assert!(slot.publish(yaw(180.125, now)));
    let reversed = timeline.sample(&slot, now + 500_000, 2_000_000, 120);
    assert!((2_000_000..2_500_000).contains(&timeline.status().prediction_ns));
    check_yaw(
        reversed,
        180.125 - 50. * timeline.status().prediction_ns as f64 * 1e-9,
    );
    // Repeated reads do not feed the prediction back into the measurement.
    assert_eq!(
        reversed,
        timeline.sample(&slot, now + 500_000, 2_000_000, 120)
    );
    let stopped = timeline.sample(&slot, now + 40_000_000, 2_000_000, 120);
    check_yaw(stopped, 180.125);
    assert_eq!(timeline.status().prediction_ns, 0);
}

#[test]
fn four_batched_slices_project_to_playout_without_inventing_new_reports() {
    let slot = AtomicHeadPoseSlot::new();
    let mut timeline = PoseTimeline::default();
    assert!(slot.publish(yaw(0., START)));
    timeline.sample(&slot, START, 0, 120);
    let latest = START + 10_000_000;
    assert!(slot.publish(yaw(3., latest)));
    let mut previous = 3.;
    for i in 1..=4 {
        // Four calls happen less than a millisecond apart. The remaining
        // device buffer and audio offset determine the predicted endpoint.
        let now = latest + i * 200_000;
        let playout = latest + 3_000_000 + i * STEP;
        let pose = timeline.sample(&slot, now, playout - now, 120);
        assert_eq!(pose.timestamp_ns, latest);
        assert_eq!(timeline.status().timestamp_ns, latest);
        let horizon = (playout - latest) as f64 * 1e-9;
        check_yaw(pose, 3. + 300. * 0.025 * (1. - (-horizon / 0.025).exp()));
        let current = bearing(pose);
        assert!(current > previous);
        previous = current;
    }
}

#[test]
fn fast_tilted_motion_reversal_and_stop_replay_without_overshoot() {
    let slot = AtomicHeadPoseSlot::new();
    let mut timeline = PoseTimeline::default();
    // A fixed pitch followed by varying yaw in listener axes. Their product
    // is noncommutative, so swapping either transform makes this test fail.
    let tilted = |degrees: f64, timestamp_ns| {
        let (x, w) = (61_f64.to_radians() / 2.).sin_cos();
        let (z, t) = (degrees.to_radians() / 2.).sin_cos();
        HeadPose {
            quat_xyzw: [x * t, -x * z, w * z, w * t].map(|v| v as f32),
            timestamp_ns,
            flags: 1,
            ..Default::default()
        }
    };
    let mut angle = 0.;
    let horizon = 0.025 * (1. - (-0.0035_f64 / 0.025).exp());
    for i in 0..400 {
        let time = START + i * STEP;
        let speed = match i {
            1..=180 => 540.,
            181..=360 => -540.,
            _ => 0.,
        };
        angle += speed / 400.;
        let mut packet = tilted(angle, time);
        if i % 3 == 0 {
            packet.quat_xyzw = packet.quat_xyzw.map(|v| -v);
        }
        assert!(slot.publish(packet));
        let got = timeline.sample(&slot, time + 500_000, 3_000_000, 120);
        let want = tilted(angle + speed * horizon, time);
        for direction in [[0., 0., -1.], [0., 1., 0.], [1., 0., 0.]] {
            let reference = want.relative_direction(direction);
            for (a, b) in got.relative_direction(direction).into_iter().zip(reference) {
                assert!((a - b).abs() < 1e-6, "sample {i}: {a} vs {b}");
            }
        }
        if speed == 0. {
            assert_eq!(timeline.status().prediction_ns, 0);
        }
    }
}

#[test]
fn irregular_reports_never_amplify_a_jump_or_recenter() {
    let slot = AtomicHeadPoseSlot::new();
    let mut timeline = PoseTimeline::default();
    for (ns, angle) in [
        (0, 1.),
        (0, 20.),         // duplicate timestamp
        (10, 20.01),      // implausible burst rate
        (2_500_010, 90.), // implausible angular speed
        (50_000_000, 91.),
    ] {
        let packet = yaw(angle, START + ns);
        assert!(slot.publish(packet));
        check_yaw(timeline.sample(&slot, START + ns, STEP, 120), angle);
        assert_eq!(timeline.status().prediction_ns, 0);
    }
    let now = START + 50_000_000 + STEP;
    assert!(slot.publish(HeadPose {
        flags: 5,
        ..yaw(90., now)
    }));
    assert!(slot.publish(yaw(90.1, now + STEP)));
    let first = timeline.sample(&slot, now + STEP, STEP, 120);
    assert!((0.1..91.0).contains(&bearing(first)));
    assert_eq!(timeline.status().prediction_ns, 0);
    let mut settled = first;
    for _ in 1..10 {
        settled = timeline.sample(&slot, now + STEP, STEP, 120);
        assert_eq!(timeline.status().prediction_ns, 0);
    }
    check_yaw(settled, 0.1);
    assert_eq!(timeline.status().prediction_ns, 0);
}

#[test]
fn mid_range_jumps_above_540_deg_per_sec_are_rejected_without_extrapolation() {
    for speed_deg_per_sec in [541., 600., 1000.] {
        let slot = AtomicHeadPoseSlot::new();
        let mut timeline = PoseTimeline::default();
        assert!(slot.publish(yaw(0., START)));
        check_yaw(timeline.sample(&slot, START, 15_000_000, 120), 0.);
        assert_eq!(timeline.status().prediction_ns, 0);

        // A jump in the 540..=1080 deg/s band at 400 Hz with 15 ms lookahead
        // must be rejected without amplifying the jump.
        let jump_deg = speed_deg_per_sec / 400.;
        let t1 = START + STEP;
        assert!(slot.publish(yaw(jump_deg, t1)));
        check_yaw(timeline.sample(&slot, t1, 15_000_000, 120), jump_deg);
        assert_eq!(
            timeline.status().prediction_ns,
            0,
            "expected {speed_deg_per_sec} deg/s jump to reject prediction"
        );

        // Also reject when a jump occurs after valid motion has initialized velocity.
        let t2 = t1 + STEP;
        let steady_deg = jump_deg + 0.5; // 200 deg/s
        assert!(slot.publish(yaw(steady_deg, t2)));
        let predicted = timeline.sample(&slot, t2, 15_000_000, 120);
        assert!(timeline.status().prediction_ns > 0);
        assert!(bearing(predicted) > steady_deg);

        let t3 = t2 + STEP;
        let second_jump_deg = steady_deg + jump_deg;
        assert!(slot.publish(yaw(second_jump_deg, t3)));
        check_yaw(timeline.sample(&slot, t3, 15_000_000, 120), second_jump_deg);
        assert_eq!(
            timeline.status().prediction_ns,
            0,
            "expected {speed_deg_per_sec} deg/s jump after motion to reject prediction"
        );
    }
}

#[test]
fn velocity_within_quantization_tolerance_clamps_to_540_deg_per_sec() {
    let slot = AtomicHeadPoseSlot::new();
    let mut timeline = PoseTimeline::default();
    let horizon = 0.025 * (1. - (-0.015_f64 / 0.025).exp());
    // 540.05 deg/s is ~4.36e-4 half-angle rad/s above 1.5 * PI (inside the 1e-3
    // quantization tolerance), so it is accepted but must clamp to 540.0 deg/s.
    let step_deg = 540.05 / 400.;

    assert!(slot.publish(yaw(0., START)));
    check_yaw(timeline.sample(&slot, START, 15_000_000, 120), 0.);

    // Initial seeding branch must clamp stored velocity to 540.0 deg/s.
    let t1 = START + STEP;
    assert!(slot.publish(yaw(step_deg, t1)));
    let seeded = timeline.sample(&slot, t1, 15_000_000, 120);
    assert!(timeline.status().prediction_ns > 0);
    check_yaw(seeded, step_deg + 540. * horizon);

    // Direction reversal branch must also clamp stored velocity to 540.0 deg/s.
    let t2 = t1 + STEP;
    assert!(slot.publish(yaw(0., t2)));
    let reversed = timeline.sample(&slot, t2, 15_000_000, 120);
    assert!(timeline.status().prediction_ns > 0);
    check_yaw(reversed, -540. * horizon);
}

#[test]
fn stale_and_reconnected_reports_follow_audio_time_across_partial_slices() {
    let slot = AtomicHeadPoseSlot::new();
    let mut timeline = PoseTimeline::default();
    let packet = HeadPose {
        pos_xyz_m: [0.3, -0.2, 0.1],
        flags: 3,
        ..yaw(120., START)
    };
    assert!(slot.publish(packet));
    check_yaw(timeline.sample(&slot, START, 0, 120), 120.);
    let cutoff = START + 100_000_000;
    check_yaw(timeline.sample(&slot, cutoff, STEP, 120), 120.);
    assert!(!timeline.status().stale);
    // Same QPC for all sub-blocks of a 10 ms callback. Recovery follows the
    // sample count, not wall time or a fixed number of calls.
    for i in 0..20 {
        let now = cutoff + 1 + i * 10_000_000;
        for frames in [1, 119, 120, 120, 120] {
            timeline.sample(&slot, now, STEP, frames);
        }
        let rendered = timeline.sample(&slot, now, 0, 0);
        let t = (i + 1) as f64 / 20.;
        let weight = 1. - t * t * (3. - 2. * t);
        check_yaw(rendered, 120. * weight);
        for (got, start) in rendered.pos_xyz_m.into_iter().zip(packet.pos_xyz_m) {
            assert!((f64::from(got) - f64::from(start) * weight).abs() < 1e-7);
        }
        assert!(timeline.status().stale);
        assert_eq!(timeline.status().timestamp_ns, START);
        assert_eq!(timeline.status().prediction_ns, 0);
    }
    let now = cutoff + 210_000_000;
    for i in 1..=20 {
        let time = now + i * STEP;
        assert!(slot.publish(yaw(-100., time)));
        let recovered = timeline.sample(&slot, time, 0, 120);
        let t = i as f64 / 20.;
        check_yaw(recovered, -100. * t * t * (3. - 2. * t));
        assert!(!timeline.status().stale);
        assert_eq!(timeline.status().timestamp_ns, time);
    }
}

#[test]
fn missed_render_deadline_across_dropout_also_fades_back() {
    let slot = AtomicHeadPoseSlot::new();
    let mut timeline = PoseTimeline::default();
    assert!(slot.publish(yaw(20., START)));
    timeline.sample(&slot, START, 0, 120);
    let time = START + 101_000_000;
    assert!(slot.publish(yaw(80., time)));
    let resumed = timeline.sample(&slot, time, STEP, 120);
    assert!((20.0..21.0).contains(&bearing(resumed)));
    assert!(!timeline.status().stale);
    assert_eq!(timeline.status().prediction_ns, 0);
}

#[test]
fn turning_through_a_half_turn_during_reacquisition_keeps_the_same_arc() {
    let slot = AtomicHeadPoseSlot::new();
    let mut timeline = PoseTimeline::default();
    assert!(slot.publish(yaw(0., START)));
    timeline.sample(&slot, START, 0, 120);
    timeline.sample(&slot, START + 200_000_000, 0, 120);
    assert!(timeline.status().stale);
    let mut previous = 0.;
    // The listener moves from 171° to 190° during the 50 ms return. Picking
    // a fresh shortest arc from the original neutral orientation would jump
    // by nearly a half turn at the midpoint.
    for i in 1..=20 {
        let now = START + 200_000_000 + i * STEP;
        assert!(slot.publish(yaw(170. + i as f64, now)));
        let rendered = timeline.sample(&slot, now, 0, 120);
        let next = bearing(rendered);
        let step = (next - previous + 180.).rem_euclid(360.) - 180.;
        assert!(
            (0.0..16.).contains(&step),
            "slice {i} jumped {step} degrees, previous {previous}, next {next}"
        );
        previous = next;
    }
    assert!((previous + 170.).abs() < 0.0001);
}

#[test]
fn compatibility_clock_holds_static_input_and_rejects_future_consumption() {
    let slot = AtomicHeadPoseSlot::new();
    let mut timeline = PoseTimeline::default();
    assert!(slot.publish(yaw(0.125, START)));
    assert_eq!(
        timeline.sample(&slot, START - 1, 0, 120),
        HeadPose::default()
    );
    assert_eq!(timeline.status().timestamp_ns, 0);
    check_yaw(timeline.sample(&slot, START, 0, 120), 0.125);
    assert!(slot.publish(yaw(0.25, START + STEP)));
    check_yaw(timeline.sample(&slot, 0, STEP, 127), 0.25);
    assert_eq!(timeline.status().prediction_ns, 0);
    assert!(slot.publish(yaw(0.375, 0)));
    for frames in [1, 127, 480, 4096] {
        check_yaw(timeline.sample(&slot, u64::MAX, STEP, frames), 0.375);
        assert_eq!(timeline.status(), PoseStatus::default());
    }
    assert!(slot.publish(HeadPose::default()));
    assert_eq!(
        timeline.sample(&slot, u64::MAX, STEP, 120),
        HeadPose::default()
    );
}
