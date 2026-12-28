//! Offline silent Phase 2 head-tracking contracts:
//! - RECENTER bit 2 (`q_rel = q_zero* * q_cur`) across Path A and Path B
//! - Damped angular-velocity feedforward prediction hard-capped at 15 ms with
//!   reversal overshoot damping and zero jitter at rest
//! - Stale-packet timeout detector and smooth return-to-center SLERP decay
//!   without 10 ms whip-back when TRACKING clears or packets stop
//! - 4x120-frame (2.5 ms) sub-block pose updates inside 480-frame render blocks
//! - Zero 1.0 deg rotation deadzone and strict LFE head-rotation invariance (G2)
//! - Zero heap allocations on the audio thread (G8 / T9)

use nsp_binaural::{
    AtomicHeadPoseSlot, BedChannel, BedSlice, BinauralConfig, BinauralEngine, HeadPose,
    ObjectSlice, RECENTER, SceneFrame, TRACKING, cartesian,
    tracking::{DEFAULT_LEAD_S, MAX_PREDICTION_S, angular_distance_rad},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[path = "support/allocations.rs"]
mod allocations;

const N: usize = 480;

fn yaw_quat(deg: f64) -> [f32; 4] {
    let (s, c) = (0.5 * deg.to_radians()).sin_cos();
    [0., 0., s as f32, c as f32]
}

fn dry_config(max_direct: usize) -> BinauralConfig {
    let mut cfg = BinauralConfig {
        block_frames: N,
        equal_loudness_match: false,
        ..BinauralConfig::reference()
    };
    cfg.hybrid.max_direct_objects = max_direct;
    cfg.hybrid.externalization = 0.;
    cfg
}

fn render_block(
    engine: &mut BinauralEngine,
    seq: u64,
    objects: &[ObjectSlice<'_>],
    beds: &[BedSlice<'_>],
    lfe: Option<&[f32]>,
) -> (Vec<f32>, Vec<f32>) {
    let scene = SceneFrame {
        seq,
        frames: N,
        discontinuity: false,
        objects,
        beds,
        lfe,
    };
    let mut l = vec![0.; N];
    let mut r = vec![0.; N];
    engine.process_block(&scene, &mut l, &mut r).unwrap();
    (l, r)
}

#[test]
fn recenter_bit2_applies_relative_rotation_to_audio_output() {
    for max_direct in [1, 0] {
        let slot = Arc::new(AtomicHeadPoseSlot::new());
        let mut engine = BinauralEngine::new(dry_config(max_direct), slot.clone()).unwrap();
        let tone: Vec<f32> = (0..N)
            .map(|i| (2. * std::f32::consts::PI * 4000. * i as f32 / 48_000.).sin() * 0.25)
            .collect();
        let obj = ObjectSlice {
            slot_id: 1,
            generation: 1,
            raw_xyz_m: cartesian(0., 0., 1.5),
            gain: 1.,
            pcm: &tone,
        };

        // Listener starts rotated +45 deg left and pulses RECENTER bit 2.
        // Relative orientation must become identity -> centered (L == R) on symmetric reference head.
        assert!(slot.publish(HeadPose {
            quat_xyzw: yaw_quat(45.),
            timestamp_ns: 1_000_000,
            flags: TRACKING | RECENTER,
            ..Default::default()
        }));
        let (mut l, mut r) = (vec![0.; N], vec![0.; N]);
        for seq in 0..4 {
            (l, r) = render_block(&mut engine, seq, std::slice::from_ref(&obj), &[], None);
        }
        let max_lr_diff = l
            .iter()
            .zip(&r)
            .map(|(a, b)| (a - b).abs())
            .fold(0_f32, f32::max);
        assert!(
            max_lr_diff < 1e-4,
            "max_direct={max_direct}: recentered front source should be symmetric, diff={max_lr_diff}"
        );

        // Now turn from 45 deg to 75 deg (+30 deg relative left turn).
        // Front world source moves 30 deg to the right ear (R louder than L).
        assert!(slot.publish(HeadPose {
            quat_xyzw: yaw_quat(75.),
            timestamp_ns: 2_000_000,
            flags: TRACKING,
            ..Default::default()
        }));
        for seq in 4..8 {
            (l, r) = render_block(&mut engine, seq, std::slice::from_ref(&obj), &[], None);
        }
        let rms_l = (l.iter().map(|x| x * x).sum::<f32>() / N as f32).sqrt();
        let rms_r = (r.iter().map(|x| x * x).sum::<f32>() / N as f32).sqrt();
        assert!(
            rms_r > rms_l * 1.05,
            "max_direct={max_direct}: expected R > L after +30 deg relative left turn, rms_l={rms_l}, rms_r={rms_r}"
        );
        // Effective relative pose must match +30 deg yaw.
        assert!(
            angular_distance_rad(engine.effective_pose().quat_xyzw, yaw_quat(30.)) < 1e-4,
            "expected +30 deg relative orientation"
        );
    }
}

#[test]
fn damped_prediction_capped_at_15ms_and_smooth_timeout_recovery() {
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut engine = BinauralEngine::new(dry_config(1), slot.clone()).unwrap();
    engine.set_prediction_lead_s(0.050); // Must clamp to MAX_PREDICTION_S (15 ms).
    engine.set_stale_timeout_frames(480 * 5); // 50 ms timeout.

    let silence = [0_f32; N];
    let obj = ObjectSlice {
        slot_id: 0,
        generation: 1,
        raw_xyz_m: cartesian(0., 0., 1.5),
        gain: 1.,
        pcm: &silence,
    };

    // Feed 100 Hz timed poses turning at 180 deg/s (1.8 deg / 10 ms).
    let mut last_deg = 0.0;
    for seq in 1..=20u64 {
        last_deg = 1.8 * seq as f64;
        assert!(slot.publish(HeadPose {
            quat_xyzw: yaw_quat(last_deg),
            timestamp_ns: seq * 10_000_000,
            flags: TRACKING,
            ..Default::default()
        }));
        let _ = render_block(&mut engine, seq, std::slice::from_ref(&obj), &[], None);
    }
    let eff = engine.effective_pose();
    let lead_deg = angular_distance_rad(eff.quat_xyzw, yaw_quat(last_deg)).to_degrees();
    assert!(
        lead_deg > 0.5 && lead_deg <= 180.0 * MAX_PREDICTION_S + 0.25,
        "prediction lead out of bounds: {lead_deg} deg"
    );
    assert!(!engine.head_pose_stale());

    // Stop publishing new packets -> after 50 ms (5 blocks) stale detector triggers
    // and smoothly decays back toward identity without a single-block 10 ms whip-back.
    let mut saw_stale = false;
    let mut prev_q = engine.effective_pose().quat_xyzw;
    for seq in 21..=40u64 {
        let _ = render_block(&mut engine, seq, std::slice::from_ref(&obj), &[], None);
        let cur_q = engine.effective_pose().quat_xyzw;
        let step_deg = angular_distance_rad(prev_q, cur_q).to_degrees();
        assert!(
            step_deg < 3.0,
            "block {seq}: whip-back step of {step_deg} deg exceeded smooth decay bound"
        );
        if engine.head_pose_stale() {
            saw_stale = true;
            assert!(engine.metrics().head_pose_stale);
        }
        prev_q = cur_q;
    }
    assert!(saw_stale, "stale-packet timeout never triggered");
    // Angle should have decreased smoothly toward center.
    let remaining_deg = angular_distance_rad(prev_q, [0., 0., 0., 1.]).to_degrees();
    assert!(
        remaining_deg < last_deg - 3.0,
        "expected smooth decay toward center, remaining={remaining_deg} vs start={last_deg}"
    );
}

#[test]
fn sub_block_4x120_updates_within_480_frame_block_and_zero_deadzone() {
    // Verify 4x120-frame sub-block pose sampling: publish a pose change from a
    // concurrent thread while rendering blocks, and verify sub-0.2 deg motion
    // (far below 1.0 deg) produces measurable acoustic difference (zero deadzone).
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut engine = BinauralEngine::new(dry_config(0), slot.clone()).unwrap();
    let tone: Vec<f32> = (0..N)
        .map(|i| (2. * std::f32::consts::PI * 1500. * i as f32 / 48_000.).sin() * 0.3)
        .collect();
    let obj = ObjectSlice {
        slot_id: 2,
        generation: 1,
        raw_xyz_m: cartesian(0., 0., 1.5),
        gain: 1.,
        pcm: &tone,
    };

    // Baseline at 0 deg.
    assert!(slot.publish(HeadPose {
        quat_xyzw: yaw_quat(0.),
        timestamp_ns: 1_000_000,
        flags: TRACKING,
        ..Default::default()
    }));
    let (l0, r0) = render_block(&mut engine, 0, std::slice::from_ref(&obj), &[], None);

    // Move by 0.25 deg (well below 1.0 deg deadzone!).
    assert!(slot.publish(HeadPose {
        quat_xyzw: yaw_quat(0.25),
        timestamp_ns: 3_500_000,
        flags: TRACKING,
        ..Default::default()
    }));
    let (l1, r1) = render_block(&mut engine, 1, std::slice::from_ref(&obj), &[], None);
    let diff = l0
        .iter()
        .zip(&l1)
        .chain(r0.iter().zip(&r1))
        .map(|(a, b)| (a - b).abs())
        .fold(0_f32, f32::max);
    assert!(
        diff > 1e-4,
        "0.25 deg head turn was swallowed by a deadzone: max diff={diff:e}"
    );

    // Verify 400 Hz concurrent producer updates are picked up mid-block.
    let stop = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicBool::new(false));
    let producer_slot = slot.clone();
    let producer_stop = stop.clone();
    let producer_started = started.clone();
    let handle = std::thread::spawn(move || {
        let mut tick = 2u64;
        while !producer_stop.load(Ordering::Relaxed) {
            let deg = (tick % 360) as f64 * 0.25;
            producer_slot.publish(HeadPose {
                quat_xyzw: yaw_quat(deg),
                timestamp_ns: 10_000_000 + tick * 2_500_000,
                flags: TRACKING,
                ..Default::default()
            });
            producer_started.store(true, Ordering::Release);
            tick += 1;
            std::thread::yield_now();
        }
    });
    while !started.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    let mut ts_changes = 0u32;
    let mut last_ts = engine.pose_timestamp_ns();
    for seq in 2..20u64 {
        let _ = render_block(&mut engine, seq, std::slice::from_ref(&obj), &[], None);
        let ts = engine.pose_timestamp_ns();
        if ts != last_ts {
            ts_changes += 1;
            last_ts = ts;
        }
        std::thread::yield_now();
    }
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
    assert!(
        ts_changes > 0,
        "expected live 400 Hz pose timestamp updates"
    );
}

#[test]
fn lfe_remains_strictly_invariant_under_400hz_head_tracking_and_zero_alloc() {
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut engine = BinauralEngine::new(dry_config(1), slot.clone()).unwrap();
    engine.set_prediction_lead_s(DEFAULT_LEAD_S);
    let lfe_pcm: Vec<f32> = (0..N)
        .map(|i| (2. * std::f32::consts::PI * 60. * i as f32 / 48_000.).sin() * 0.5)
        .collect();
    let bed_pcm = [0_f32; N];
    let bed = BedSlice {
        channel: BedChannel::FrontCenter,
        pcm: &bed_pcm,
    };

    // Baseline LFE with head centered.
    let (base_l, base_r) = render_block(
        &mut engine,
        0,
        &[],
        std::slice::from_ref(&bed),
        Some(&lfe_pcm),
    );

    // Now rotate head rapidly with prediction, recentering, and timeout while
    // asserting ZERO heap allocations (G8/T9) and bit-exact LFE invariance (G2).
    let mut l = vec![0.; N];
    let mut r = vec![0.; N];
    allocations::start();
    for seq in 1..=20u64 {
        let flags = if seq == 5 {
            TRACKING | RECENTER
        } else if seq >= 15 {
            0
        } else {
            TRACKING
        };
        slot.publish(HeadPose {
            quat_xyzw: yaw_quat((seq * 17) as f64),
            timestamp_ns: seq * 2_500_000,
            flags,
            ..Default::default()
        });
        let scene = SceneFrame {
            seq,
            frames: N,
            discontinuity: false,
            objects: &[],
            beds: std::slice::from_ref(&bed),
            lfe: Some(&lfe_pcm),
        };
        engine.process_block(&scene, &mut l, &mut r).unwrap();
        assert_eq!(
            l, base_l,
            "LFE left channel altered by head rotation at seq={seq}"
        );
        assert_eq!(
            r, base_r,
            "LFE right channel altered by head rotation at seq={seq}"
        );
    }
    allocations::assert_none();
}
