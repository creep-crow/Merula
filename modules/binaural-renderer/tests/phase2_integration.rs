//! Public renderer calls. QPC times below describe an offline replay, so
//! these checks do not measure physical sensor or device latency.
use nsp_binaural::{
    ActiveTransfer, AtomicHeadPoseSlot, BedChannel, BedSlice, BinauralConfig, BinauralEngine,
    BinauralError, BinauralMode, DecoderMode, HeadPose, ObjectSlice, POSE_STEP_FRAMES, SceneFrame,
    brir::BrirRoom,
    brir_profile::{BrirEmitter, PreparedBrir},
};
use std::sync::Arc;

#[path = "support/allocations.rs"]
mod allocations;

const N: usize = POSE_STEP_FRAMES;

fn dry(frames: usize) -> BinauralConfig {
    let mut cfg = BinauralConfig {
        block_frames: frames,
        equal_loudness_match: false,
        ..BinauralConfig::reference()
    };
    cfg.hybrid.externalization = 0.;
    cfg
}

fn pose(timestamp_ns: u64, degrees: f32) -> HeadPose {
    let (s, c) = (0.5 * degrees.to_radians()).sin_cos();
    HeadPose {
        quat_xyzw: [0., 0., s, c],
        timestamp_ns,
        flags: 1,
        ..Default::default()
    }
}

#[test]
fn each_subdegree_turn_changes_the_rendered_interaural_delay() {
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut engine = BinauralEngine::new(dry(N), slot.clone()).unwrap();
    let mut impulse = [0.; N];
    impulse[0] = 1.;
    let (mut left, mut right) = ([0.; N], [0.; N]);
    let delay = |ir: &[f32]| {
        let mass: f64 = ir.iter().copied().map(f64::from).sum();
        let moment: f64 = ir
            .iter()
            .enumerate()
            .map(|(i, &x)| i as f64 * f64::from(x))
            .sum();
        moment / mass
    };
    // Four successive clicks on the same world ray. Distinct sources avoid
    // conflating the pose with a moving voice's deliberate delay glide.
    for (step, angle) in [-0.375_f32, -0.125, 0.125, 0.375].into_iter().enumerate() {
        let now = 1_000_000_000 + step as u64 * 2_500_000;
        assert!(slot.publish(pose(now, angle)));
        let sources = [ObjectSlice {
            slot_id: step as u32,
            generation: 1,
            raw_xyz_m: [0., 0., -1.],
            gain: 1.,
            pcm: &impulse,
        }];
        let frame = SceneFrame {
            seq: 1,
            frames: N,
            discontinuity: false,
            objects: &sources,
            beds: &[],
            lfe: None,
        };
        engine
            .process_block_timed(&frame, &mut left, &mut right, now, 0)
            .unwrap();
        let observed = delay(&right) - delay(&left);
        // Analytic spherical head. Turning left moves a stationary front
        // source to the listener's right, so right minus left is negative.
        let expected = -3. * 0.0875 * f64::from(angle).to_radians().sin() * 48_000. / 343.;
        assert!(
            (observed - expected).abs() < 0.001,
            "slice {step}: {observed} vs {expected}"
        );
    }
}

#[test]
fn timed_slices_use_only_accepted_reports_and_preserve_history_on_rejection() {
    assert_eq!(4 * N, 480);
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut engine = BinauralEngine::new(dry(N), slot.clone()).unwrap();
    let mut reference = BinauralEngine::new(dry(N), slot.clone()).unwrap();
    let pcm = std::array::from_fn::<_, N, _>(|i| (i as f32 * 0.32).sin() * 0.125);
    let objects = [ObjectSlice {
        slot_id: 13,
        generation: 4,
        raw_xyz_m: [-1., 0., -2.],
        gain: -0.5,
        pcm: &pcm,
    }];
    let beds = [BedSlice {
        channel: BedChannel::TopBackRight,
        pcm: &pcm,
    }];
    let mut frame = SceneFrame {
        seq: 1,
        frames: N,
        discontinuity: true,
        objects: &objects,
        beds: &beds,
        lfe: None,
    };
    let (mut left, mut right) = ([0.; N], [0.; N]);
    let (mut ref_l, mut ref_r) = ([0.; N], [0.; N]);
    for step in 0..4 {
        let timestamp = 1_000_000_000 + step * 2_500_000;
        let now = timestamp + 500_000;
        let before = engine.pose_status();
        assert!(slot.publish(pose(timestamp, step as f32 * 0.75)));
        assert_eq!(engine.pose_status(), before);
        if step == 2 {
            // An invalid request, even with a discontinuity and a newer
            // tracker packet, may not consume that packet or clear history.
            left.fill(1.);
            right.fill(-1.);
            let bad = SceneFrame {
                discontinuity: true,
                lfe: Some(&pcm[1..]),
                ..frame
            };
            assert_eq!(
                engine.process_block_timed(&bad, &mut left, &mut right, now, 3_000_000),
                Err(BinauralError::InvalidFrameLength {
                    expected: N,
                    got: N - 1
                })
            );
            assert_eq!(left, [1.; N]);
            assert_eq!(right, [-1.; N]);
            assert_eq!(engine.pose_status(), before);
        }
        engine
            .process_block_timed(&frame, &mut left, &mut right, now, 3_000_000)
            .unwrap();
        reference
            .process_block_timed(&frame, &mut ref_l, &mut ref_r, now, 3_000_000)
            .unwrap();
        assert_eq!(left, ref_l);
        assert_eq!(right, ref_r);
        assert!(left.iter().any(|x| x.abs() > 0.001));
        assert_eq!(engine.pose_timestamp_ns(), timestamp);
        assert_eq!(engine.metrics_at(now).head_pose_age_us, 500);
        let status = engine.pose_status();
        assert_eq!(status.timestamp_ns, timestamp);
        assert!(!status.contended && !status.stale);
        if step > 0 {
            assert!((1..=15_000_000).contains(&status.prediction_ns));
        }
        frame.discontinuity = false;
    }
    engine
        .process_block_timed(&frame, &mut left, &mut right, 1_200_000_000, 0)
        .unwrap();
    assert!(engine.pose_status().stale);
    engine.reset();
    assert_eq!(engine.pose_status(), Default::default());
    assert_eq!(engine.pose_timestamp_ns(), 0);
}

#[test]
fn untimed_and_zero_clock_paths_share_the_same_odd_block_contract() {
    const FRAMES: usize = 127;
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut old = BinauralEngine::new(dry(FRAMES), slot.clone()).unwrap();
    let mut timed = BinauralEngine::new(dry(FRAMES), slot.clone()).unwrap();
    let impulse = std::array::from_fn::<_, FRAMES, _>(|i| if i == FRAMES - 1 { 0.5 } else { 0. });
    let bed = [BedSlice {
        channel: BedChannel::SideLeft,
        pcm: &impulse,
    }];
    let (mut left, mut right) = ([0.; FRAMES], [0.; FRAMES]);
    let (mut ref_l, mut ref_r) = ([0.; FRAMES], [0.; FRAMES]);
    for seq in 1..=6 {
        assert!(slot.publish(pose(seq * 1_000_000, seq as f32)));
        let frame = SceneFrame {
            seq,
            frames: FRAMES,
            discontinuity: false,
            objects: &[],
            beds: &bed,
            lfe: None,
        };
        old.process_block(&frame, &mut ref_l, &mut ref_r).unwrap();
        timed
            .process_block_timed(&frame, &mut left, &mut right, 0, 15_000_000)
            .unwrap();
        assert_eq!(left, ref_l);
        assert_eq!(right, ref_r);
        assert_eq!(timed.pose_status(), old.pose_status());
        assert_eq!(timed.pose_status().prediction_ns, 0);
    }
}

fn front_back() -> PreparedBrir {
    let impulse = |gain, delay| {
        let mut ir = vec![0.; 147];
        ir[delay] = gain;
        ir[141 + delay] = gain * 0.25;
        ir
    };
    PreparedBrir::from_emitters(
        vec![
            BrirEmitter {
                direction: BedChannel::FrontCenter.direction(),
                ir: [impulse(0.7, 0), impulse(-0.25, 3)],
                measurement: 0,
                emitter: 0,
            },
            BrirEmitter {
                direction: BedChannel::BackCenter.direction(),
                ir: [impulse(0.1, 2), impulse(0.5, 1)],
                measurement: 0,
                emitter: 1,
            },
        ],
        None,
    )
    .unwrap()
}

#[test]
fn antipodal_beds_do_not_cancel_in_a_stereo_premix_before_convolution() {
    let mut cfg = dry(N);
    cfg.mode = BinauralMode::MeasuredControlRoomBrir;
    let profile = front_back();
    let expected: Vec<[f32; 2]> = (0..147)
        .map(|i| {
            std::array::from_fn(|e| profile.emitters[0].ir[e][i] - profile.emitters[1].ir[e][i])
        })
        .collect();
    let room = BrirRoom::new(profile, N).unwrap();
    let mut engine = BinauralEngine::with_brir(cfg.clone(), Arc::default(), room).unwrap();
    // Front starts at tap 0, back at tap 1, plus 48 frames of common pad.
    assert_eq!(engine.warmup_frames(), 49);
    let mut left = [0.; N];
    let mut right = [0.; N];
    let mut front = [0.; N];
    let mut back = [0.; N];
    front[N - 1] = 1.;
    back[N - 1] = -1.;
    let beds = [
        BedSlice {
            channel: BedChannel::FrontCenter,
            pcm: &front,
        },
        BedSlice {
            channel: BedChannel::BackCenter,
            pcm: &back,
        },
    ];
    // These two centre beds cancel exactly if first sent to the old stereo
    // matrix. In the measured room each must excite its own direction.
    let bass = [0.125; N];
    for block in 0..4 {
        let frame = SceneFrame {
            seq: block as u64,
            frames: N,
            discontinuity: false,
            objects: &[],
            beds: if block == 0 { &beds } else { &[] },
            lfe: Some(&bass),
        };
        engine.process_block(&frame, &mut left, &mut right).unwrap();
        assert_eq!(engine.bass(), &bass);
        if block == 0 {
            assert_eq!(engine.metrics().active_bed_channels, 2);
            assert!(engine.tail_frames() >= 48 + 146);
            let mut invalid = cfg.clone();
            invalid.brir.brir_path = Some("not-prepared.sofa".into());
            assert!(!engine.update(&invalid));
        }
        for (i, programme) in engine.programme().iter().enumerate() {
            let at = block * N + i;
            let reference = at
                .checked_sub(N - 1 + 48)
                .and_then(|j| expected.get(j))
                .copied()
                .unwrap_or_default();
            for (ear, full) in [left[i], right[i]].into_iter().enumerate() {
                assert!(
                    (programme[ear] - reference[ear]).abs() < 3.16e-6,
                    "frame {at} ear {ear}: {} vs {}",
                    programme[ear],
                    reference[ear]
                );
                assert_eq!(full, programme[ear] + bass[i]);
            }
        }
    }
    engine.reset();
    assert_eq!(engine.programme(), &[[0.; 2]; N]);
    assert_eq!(engine.bass(), &[0.; N]);
}

#[test]
fn room_with_insufficient_scratch_is_refused_at_construction() {
    let small = BrirRoom::new(front_back(), N - 1).unwrap();
    assert!(matches!(
        BinauralEngine::with_brir(dry(N), Arc::default(), small),
        Err(BinauralError::InvalidConfig(_))
    ));
}

#[test]
fn quiet_lfe_survives_stereo_rounding_and_clears_on_the_next_block() {
    let mut cfg = dry(N);
    cfg.mode = BinauralMode::ReferenceCrossfeed;
    let mut engine = BinauralEngine::new(cfg, Arc::default()).unwrap();
    let programme = [0.75; N];
    let quiet = [2_f32.powi(-30); N];
    let beds = [BedSlice {
        channel: BedChannel::FrontCenter,
        pcm: &programme,
    }];
    let mut frame = SceneFrame {
        seq: 0,
        frames: N,
        discontinuity: false,
        objects: &[],
        beds: &beds,
        lfe: Some(&quiet),
    };
    let (mut left, mut right) = ([0.; N], [0.; N]);
    engine.process_block(&frame, &mut left, &mut right).unwrap();
    // At this programme level the stereo sum has rounded away the tiny
    // difference. The resource fade must still receive the exact bass.
    assert_eq!(left[N - 1], engine.programme()[N - 1][0]);
    assert!(left[N - 1] > 0.5);
    assert_eq!(engine.bass(), &quiet);
    let before = engine.programme().to_vec();
    let bad = SceneFrame {
        discontinuity: true,
        lfe: Some(&[f32::NAN; N]),
        ..frame
    };
    assert_eq!(
        engine.process_block(&bad, &mut left, &mut right),
        Err(BinauralError::NonFiniteInput),
    );
    assert_eq!(engine.bass(), &quiet);
    assert_eq!(engine.programme(), before);
    frame.lfe = None;
    engine.process_block(&frame, &mut left, &mut right).unwrap();
    assert_eq!(engine.bass(), &[0.; N]);
}

#[test]
fn prepared_stereo_matrix_retains_long_predelay_only_while_active() {
    struct Delay {
        line: [[f32; 2]; N + 17],
        cursor: usize,
    }
    impl nsp_binaural::room::MeasuredRoom for Delay {
        fn reset(&mut self) {
            self.line.fill([0.; 2]);
            self.cursor = 0;
        }
        fn tail_frames(&self) -> usize {
            self.line.len()
        }
        fn process(&mut self, stereo: &mut [[f32; 2]]) {
            for pair in stereo {
                std::mem::swap(pair, &mut self.line[self.cursor]);
                self.cursor = (self.cursor + 1) % self.line.len();
            }
        }
    }
    let mut cfg = dry(N);
    cfg.mode = BinauralMode::ReferenceCrossfeed;
    let mut engine = BinauralEngine::with_room(
        cfg.clone(),
        Arc::default(),
        Some(Box::new(Delay {
            line: [[0.; 2]; N + 17],
            cursor: 0,
        })),
    )
    .unwrap();
    assert_eq!(engine.warmup_frames(), 48);
    cfg.mode = BinauralMode::MeasuredControlRoomBrir;
    assert!(engine.update(&cfg));
    assert_eq!(engine.warmup_frames(), N + 17);
    engine.reset();
    assert_eq!(engine.warmup_frames(), N + 17);
    cfg.mode = BinauralMode::DynamicHybridSpatial;
    assert!(engine.update(&cfg));
    assert_eq!(engine.warmup_frames(), N + 17);
    engine.reset();
    assert_eq!(engine.warmup_frames(), 48);
}

#[test]
fn opposing_sources_keep_a_binaural_late_field_when_the_mono_sum_is_zero() {
    const BLOCK: usize = 480;
    let mut cfg = dry(BLOCK);
    cfg.hybrid.externalization = 1.;
    cfg.hybrid.drr_front_protect_db = 0.;
    let mut engine = BinauralEngine::new(cfg, Arc::default()).unwrap();
    let mut impulse = [0.; BLOCK];
    impulse[0] = 1.;
    let opposite = impulse.map(|x| -x);
    let (mut left, mut right) = ([0.; BLOCK], [0.; BLOCK]);
    let below = [ObjectSlice {
        slot_id: 2,
        generation: 1,
        raw_xyz_m: [0., -1., 0.],
        gain: 1.,
        pcm: &opposite,
    }];
    use BedChannel::{BackCenter, FrontCenter, FrontLeft, FrontRight, TopCenter};
    for (positive, negative) in [
        (FrontLeft, Some(FrontRight)),
        (FrontCenter, Some(BackCenter)),
        (TopCenter, None),
    ] {
        engine.reset();
        let beds = [
            BedSlice {
                channel: positive,
                pcm: &impulse,
            },
            BedSlice {
                channel: negative.unwrap_or(FrontRight),
                pcm: &opposite,
            },
        ];
        let (mut ll, mut rr, mut lr) = (0_f64, 0_f64, 0_f64);
        for block in 0..20 {
            let frame = SceneFrame {
                seq: block,
                frames: BLOCK,
                discontinuity: false,
                objects: if block == 0 && negative.is_none() {
                    &below
                } else {
                    &[]
                },
                beds: if block == 0 {
                    &beds[..1 + usize::from(negative.is_some())]
                } else {
                    &[]
                },
                lfe: None,
            };
            engine.process_block(&frame, &mut left, &mut right).unwrap();
            if block >= 5 {
                // The dry IR and all first-order reflections in this fixture
                // have finished. Observe 50 to 200 ms of the diffuse return.
                for (&l, &r) in left.iter().zip(&right) {
                    let (l, r) = (f64::from(l), f64::from(r));
                    ll += l * l;
                    rr += r * r;
                    lr += l * r;
                }
            }
        }
        let ic = lr / (ll * rr).sqrt();
        eprintln!("{positive:?} anti-phase late: L²={ll:.6e} R²={rr:.6e} IC={ic:.6}");
        assert!(ll > 1e-7 && rr > 1e-7);
        assert!(ic.abs() < 0.95, "late ears collapsed to a signed mono copy");
    }
}

const DELAY: usize = 2400;

struct StaggeredMatrix {
    delayed: Vec<f32>,
    cursor: usize,
}

impl nsp_binaural::room::MeasuredRoom for StaggeredMatrix {
    fn reset(&mut self) {
        self.delayed.fill(0.);
        self.cursor = 0;
    }

    fn tail_frames(&self) -> usize {
        self.delayed.len()
    }

    fn process(&mut self, frames: &mut [[f32; 2]]) {
        for frame in frames {
            let [l, r] = *frame;
            let late = self.delayed[self.cursor];
            self.delayed[self.cursor] = l;
            self.cursor = (self.cursor + 1) % self.delayed.len();
            *frame = [0.75 * late + 0.25 * r, 0.25 * late + 0.75 * r];
        }
    }
}

fn staggered_room(cfg: BinauralConfig, scene: bool) -> BinauralEngine {
    if !scene {
        let room = StaggeredMatrix {
            delayed: vec![0.; DELAY],
            cursor: 0,
        };
        return BinauralEngine::with_room(cfg, Arc::default(), Some(Box::new(room))).unwrap();
    }
    let column = |channel: BedChannel, emitter: usize, delays: [usize; 2]| {
        let mut ir = [vec![0.; DELAY + 11], vec![0.; DELAY + 11]];
        ir[0][delays[0]] = if emitter == 0 { 0.75 } else { 0.25 };
        ir[1][delays[1]] = if emitter == 0 { 0.25 } else { 0.75 };
        BrirEmitter {
            direction: channel.direction(),
            ir,
            measurement: 0,
            emitter,
        }
    };
    let profile = PreparedBrir::from_emitters(
        vec![
            column(BedChannel::FrontLeft, 0, [DELAY, DELAY + 7]),
            column(BedChannel::FrontRight, 1, [5, 0]),
        ],
        None,
    )
    .unwrap();
    let room = BrirRoom::new(profile, N).unwrap();
    BinauralEngine::with_brir(cfg, Arc::default(), room).unwrap()
}

#[test]
fn last_column_primes_the_switch_without_shifting_the_first_column() {
    for scene in [false, true] {
        let mut cfg = dry(N);
        cfg.mode = BinauralMode::ReferenceCrossfeed;
        let mut engine = staggered_room(cfg.clone(), scene);
        let programme = [0.25; N];
        let beds = [BedSlice {
            channel: BedChannel::FrontLeft,
            pcm: &programme,
        }];
        let frame = SceneFrame {
            seq: 1,
            frames: N,
            discontinuity: false,
            objects: &[],
            beds: &beds,
            lfe: None,
        };
        let (mut left, mut right) = ([0.; N], [0.; N]);
        for _ in 0..10 {
            engine.process_block(&frame, &mut left, &mut right).unwrap();
        }
        cfg.mode = BinauralMode::MeasuredControlRoomBrir;
        assert!(engine.update(&cfg));
        // The FR column starts at zero. The same 48-frame pad applies to
        // both columns, preserving the FL lag and its seven-sample ITD.
        assert_eq!(engine.warmup_frames(), DELAY + 48);
        for block in 0..32 {
            engine.process_block(&frame, &mut left, &mut right).unwrap();
            for (i, &x) in left.iter().enumerate() {
                assert!(x > 0.1, "scene={scene}, sample {}: {x}", block * N + i);
            }
            assert_eq!(
                engine.metrics().mode_xfade_active,
                (block + 1) * N < DELAY + 48 + 960
            );
        }
        engine.reset();
        let mut pulse = [0.; N];
        pulse[0] = 1.;
        let right_bed = [BedSlice {
            channel: BedChannel::FrontRight,
            pcm: &pulse,
        }];
        let frame = SceneFrame {
            beds: &right_bed,
            ..frame
        };
        engine.process_block(&frame, &mut left, &mut right).unwrap();
        assert_eq!(right.iter().position(|x| x.abs() > 1e-5), Some(48));
        assert_eq!(
            left.iter().position(|x| x.abs() > 1e-5),
            Some(if scene { 53 } else { 48 })
        );
    }
}

fn with_directional_room(cfg: BinauralConfig, slot: &Arc<AtomicHeadPoseSlot>) -> BinauralEngine {
    let room = BrirRoom::new(front_back(), cfg.block_frames).unwrap();
    BinauralEngine::with_brir(cfg, slot.clone(), room).unwrap()
}

#[test]
fn dormant_resource_edits_preserve_each_active_path_without_allocating() {
    use BinauralMode::{DynamicHybridSpatial, MeasuredControlRoomBrir, ReferenceCrossfeed};
    for mode in [
        ReferenceCrossfeed,
        DynamicHybridSpatial,
        MeasuredControlRoomBrir,
    ] {
        let slot = Arc::new(AtomicHeadPoseSlot::new());
        let mut cfg = dry(N);
        cfg.mode = mode;
        cfg.hybrid.externalization = 0.7;
        let make = || {
            if mode == MeasuredControlRoomBrir {
                with_directional_room(cfg.clone(), &slot)
            } else {
                BinauralEngine::new(cfg.clone(), slot.clone()).unwrap()
            }
        };
        let mut engine = make();
        let mut reference = make();
        let mut changed = cfg.clone();
        changed.brir.brir_path = Some("new-room.wav".into());
        if mode == MeasuredControlRoomBrir {
            // An actual replacement head is dormant during BRIR processing.
            changed.hybrid.sofa_path =
                Some(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/phase0.sofa").into());
        }
        let mut replacement = with_directional_room(changed.clone(), &slot);
        let mut x = [0.; N];
        x[N - 1] = 1.;
        let pulse = [BedSlice {
            channel: BedChannel::FrontLeft,
            pcm: &x,
        }];
        let mut frame = SceneFrame {
            seq: 1,
            frames: N,
            discontinuity: false,
            objects: &[],
            beds: &pulse,
            lfe: Some(&x),
        };
        let (mut left, mut right) = ([0.; N], [0.; N]);
        let (mut ref_l, mut ref_r) = ([0.; N], [0.; N]);
        assert!(slot.publish(pose(1_000_000_000, 0.)));
        engine
            .process_block_timed(&frame, &mut left, &mut right, 1_000_000_000, 2_500_000)
            .unwrap();
        reference
            .process_block_timed(&frame, &mut ref_l, &mut ref_r, 1_000_000_000, 2_500_000)
            .unwrap();
        let same_room = mode == MeasuredControlRoomBrir;
        allocations::start();
        let transfer = engine.retain_active(&mut replacement, same_room);
        allocations::assert_none();
        let live = if mode == DynamicHybridSpatial {
            assert_eq!(transfer, ActiveTransfer::KeepCurrent);
            &mut engine
        } else {
            assert_eq!(transfer, ActiveTransfer::UseNew);
            &mut replacement
        };
        assert_eq!(live.bass(), reference.bass());
        assert_eq!(live.programme(), reference.programme());
        assert_eq!(live.pose_status(), reference.pose_status());
        assert_eq!(live.tail_frames(), reference.tail_frames());
        frame.beds = &[];
        frame.lfe = None;
        let mut peak = 0_f32;
        for i in 1..=50 {
            let t = 1_000_000_000 + i * 2_500_000;
            assert!(slot.publish(pose(t, i as f32 * 0.5)));
            live.process_block_timed(&frame, &mut left, &mut right, t, 2_500_000)
                .unwrap();
            reference
                .process_block_timed(&frame, &mut ref_l, &mut ref_r, t, 2_500_000)
                .unwrap();
            assert_eq!(left, ref_l, "{mode:?} L at {i}");
            assert_eq!(right, ref_r, "{mode:?} R at {i}");
            assert_eq!(live.pose_status(), reference.pose_status());
            peak = left.iter().chain(&right).fold(peak, |p, x| p.max(x.abs()));
        }
        assert!(peak > 0.05, "lost pending {mode:?} response");
        // The dormant replacement is available immediately and its warmup
        // comes from the new columns, not the room that was retired.
        changed.mode = MeasuredControlRoomBrir;
        assert!(live.update(&changed));
        assert_eq!(live.warmup_frames(), 49);
    }
}

#[test]
fn retention_rejects_incompatible_or_audibly_changed_resources() {
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut cfg = dry(N);
    cfg.mode = BinauralMode::MeasuredControlRoomBrir;
    let mut engine = with_directional_room(cfg.clone(), &slot);
    let mut replacement = with_directional_room(cfg.clone(), &slot);
    assert_eq!(
        engine.retain_active(&mut replacement, false),
        ActiveTransfer::Fade
    );
    cfg.equal_loudness_match = true;
    assert!(replacement.update(&cfg));
    allocations::start();
    assert_eq!(
        engine.retain_active(&mut replacement, true),
        ActiveTransfer::KeepCurrent
    );
    allocations::assert_none();
    // The scalar edit is adopted by the live engine in place. No mode fade is
    // started and the replacement remains a dormant ownership bank.
    assert!(!engine.metrics().mode_xfade_active);
    let mut expected = with_directional_room(cfg.clone(), &slot);
    let pcm = [0.25_f32; N];
    let beds = [BedSlice {
        channel: BedChannel::FrontLeft,
        pcm: &pcm,
    }];
    let mut frame = SceneFrame {
        seq: 0,
        frames: N,
        discontinuity: false,
        objects: &[],
        beds: &beds,
        lfe: None,
    };
    let (mut left, mut right) = ([0.; N], [0.; N]);
    let (mut expected_left, mut expected_right) = ([0.; N], [0.; N]);
    for seq in 0..9 {
        frame.seq = seq;
        engine.process_block(&frame, &mut left, &mut right).unwrap();
        expected
            .process_block(&frame, &mut expected_left, &mut expected_right)
            .unwrap();
    }
    assert_eq!(left, expected_left);
    assert_eq!(right, expected_right);
    assert!(left.iter().chain(&right).any(|x| x.abs() > 1e-4));
    assert!(!engine.metrics().mode_xfade_active);
    let mut trimmed_cfg = cfg.clone();
    trimmed_cfg.brir.decay_trim_s = Some(0.25);
    let mut trimmed = with_directional_room(trimmed_cfg, &slot);
    assert_eq!(
        engine.retain_active(&mut trimmed, true),
        ActiveTransfer::Fade
    );
    cfg.mode = BinauralMode::DynamicHybridSpatial;
    assert!(engine.update(&cfg));
    assert!(replacement.update(&cfg));
    assert_eq!(
        engine.retain_active(&mut replacement, true),
        ActiveTransfer::Fade
    );
    engine.reset();
    replacement.reset();
    let mut magls_cfg = cfg.clone();
    magls_cfg.hybrid.decoder = DecoderMode::MagLsPc;
    let mut magls = with_directional_room(magls_cfg, &slot);
    assert_eq!(engine.retain_active(&mut magls, true), ActiveTransfer::Fade);
    let mut other_slot = with_directional_room(cfg.clone(), &Arc::default());
    assert_eq!(
        engine.retain_active(&mut other_slot, true),
        ActiveTransfer::Fade
    );
    cfg.hybrid.sofa_path =
        Some(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/phase0.sofa").into());
    let mut external = with_directional_room(cfg.clone(), &slot);
    assert_eq!(
        engine.retain_active(&mut external, true),
        ActiveTransfer::Fade
    );
    // Reopening the same source creates independent HRTF and filter objects.
    // Their equal content is determined on the control thread.
    let mut reopened = with_directional_room(cfg, &slot);
    allocations::start();
    let result = external.retain_active(&mut reopened, true);
    allocations::assert_none();
    assert_eq!(result, ActiveTransfer::KeepCurrent);
}

#[test]
fn measured_head_identity_follows_the_approved_bytes_across_renames_and_overwrites() {
    use std::{fs, io::Write, path::PathBuf};
    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    let source = include_bytes!("data/phase0.sofa");
    let other = include_bytes!("data/MRN-ARI.sofa");
    assert_eq!(source.len(), other.len());
    assert_ne!(source.as_slice(), other.as_slice());
    let path = std::env::current_exe()
        .unwrap()
        .with_file_name(format!("transfer-{}.sofa", std::process::id()));
    let mut sink = fs::File::create_new(&path).unwrap();
    let fixture = Fixture(path);
    sink.write_all(source).unwrap();
    drop(sink);
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut cfg = dry(N);
    cfg.hybrid.sofa_path =
        Some(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/phase0.sofa").into());
    let mut live = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
    cfg.hybrid.sofa_path = Some(fixture.0.to_str().unwrap().into());
    let mut renamed = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
    assert_eq!(
        live.retain_active(&mut renamed, true),
        ActiveTransfer::KeepCurrent
    );
    assert!(live.update(&cfg));
    // Same path, same length, different validated contents. No reuse.
    fs::write(&fixture.0, other).unwrap();
    let mut replaced = BinauralEngine::new(cfg, slot).unwrap();
    assert_eq!(
        live.retain_active(&mut replaced, true),
        ActiveTransfer::Fade
    );
}
