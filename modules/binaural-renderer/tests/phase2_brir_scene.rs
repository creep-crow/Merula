//! Verify the public scene path independently of its spherical mesh, mode
//! calibration and FFT kernels. Each signal below exists in memory only.
use nsp_binaural::{
    BedChannel, BedSlice, BinauralConfig, BinauralEngine, BinauralMode, HeadPose, ObjectSlice,
    SceneFrame,
    brir::{BrirRoom, LateTailMode, T_MIX_FRAMES},
    brir_profile::{BrirEmitter, PreparedBrir},
    cartesian,
};
use std::f64::consts::FRAC_PI_2;
#[path = "support/allocations.rs"]
mod allocations;
#[path = "support/scene_harness.rs"]
mod scene_harness;
use scene_harness::{compare, frame, yaw_rad as yaw};

const N: usize = 480;

fn row(index: usize, direction: [f64; 3], ir: [Vec<f32>; 2]) -> BrirEmitter {
    BrirEmitter {
        direction,
        ir,
        measurement: 0,
        emitter: index,
    }
}

// All channels including the extra PCM-only positions. Change their
// recording order and give each a distinctive time, ear and sign pattern.
fn labelled_room() -> PreparedBrir {
    let rows = BedChannel::ALL
        .into_iter()
        .rev()
        .filter(|&c| c != BedChannel::LowFrequency)
        .enumerate()
        .map(|(i, c)| {
            let ir = [0, 1].map(|e| {
                let mut h = vec![0.; 1073];
                h[2 * i + e] = [0.6, -0.24][e] + 0.006 * i as f32;
                h[65 + 3 * i + 11 * e] = 0.12;
                h[703 + i + 16 * e] = -0.11;
                h[1072] = [0.02, 0.01][e];
                h
            });
            row(i, c.direction(), ir)
        })
        .collect();
    PreparedBrir::from_emitters(rows, None).unwrap()
}

/// Independent time-domain convolution in double precision. Inputs may
/// overlap in time, contain negative gains, or end partway through a block.
fn reference(dest: &mut [[f64; 2]], offset: usize, x: &[f32], gain: f64, h: &[Vec<f32>; 2]) {
    for (ear, ir) in h.iter().enumerate() {
        for (k, &coefficient) in ir.iter().enumerate() {
            if coefficient != 0. {
                for (frame, &v) in dest[offset + k..].iter_mut().zip(x) {
                    frame[ear] += gain * f64::from(v) * f64::from(coefficient);
                }
            }
        }
    }
}

#[test]
fn every_bed_and_signed_objects_reproduce_independent_direct_convolution() {
    let p = labelled_room();
    let mut inputs = Vec::new();
    let mut expected = vec![[0.; 2]; 4 * N];
    let onset = 48_usize.saturating_sub(p.onset);
    for (i, &channel) in BedChannel::ALL.iter().enumerate() {
        let mut x = vec![0.; N];
        x[5 * i] = (i as f32 + 1.) / 64.;
        x[479 - i] = -0.25;
        if channel == BedChannel::LowFrequency {
            // LFE is immediate and equal in the two ears.
            for (sample, &v) in expected.iter_mut().zip(&x) {
                for ear in sample {
                    *ear += f64::from(v);
                }
            }
        } else {
            let response = p
                .emitters
                .iter()
                .find(|r| {
                    r.direction
                        .iter()
                        .zip(channel.direction())
                        .all(|(&a, b)| (a - b).abs() < 1e-9)
                })
                .unwrap();
            reference(&mut expected, onset, &x, 1., &response.ir);
        }
        inputs.push(x);
    }
    let beds: Vec<_> = BedChannel::ALL
        .into_iter()
        .zip(&inputs)
        .map(|(channel, x)| BedSlice { channel, pcm: x })
        .collect();
    let wave: Vec<_> = (0..N)
        .map(|i| ((i % 23) as f32 - 11.) * 0.0078125)
        .collect();
    let objects: Vec<_> = [0, 7, 14]
        .into_iter()
        .enumerate()
        .map(|(i, j)| {
            let response = &p.emitters[j];
            let gain = [1.25, -0.5, -1.0][i];
            reference(&mut expected, onset, &wave, f64::from(gain), &response.ir);
            ObjectSlice {
                gain,
                slot_id: i as u32,
                ..scene_harness::object_with(1, 7, response.direction.map(|v| 3. * v), &wave)
            }
        })
        .collect();
    let room = BrirRoom::new(p, N).unwrap();
    assert_eq!(room.responses().len(), 21);
    let mut engine = BinauralEngine::with_brir(
        BinauralConfig {
            mode: BinauralMode::MeasuredControlRoomBrir,
            equal_loudness_match: false,
            ..BinauralConfig::reference()
        },
        Default::default(),
        room,
    )
    .unwrap();
    let mut got = Vec::new();
    for block in 0..4 {
        let input = if block == 0 {
            frame(N, &objects, &beds)
        } else {
            frame(N, &[], &[])
        };
        let (mut l, mut r) = ([0.; N], [0.; N]);
        engine.process_block(&input, &mut l, &mut r).unwrap();
        if block == 0 {
            assert!(engine.tail_frames() >= onset + 1072);
        }
        got.extend(l.into_iter().zip(r).map(|(a, b)| [a, b]));
    }
    assert!(expected[N - 1 + 1072 + onset][0].abs() > 1e-3);
    let peak = compare(&got, &expected);
    eprintln!(
        "BRIR 21 directional beds + LFE + 3 objects, {} frames, peak error {peak:e}",
        got.len()
    );
}

fn discrete_pair(n: usize) -> BrirRoom {
    let p = PreparedBrir::from_emitters(
        vec![
            row(0, [-1., 0., 0.], [vec![1.], vec![0.]]),
            row(1, [1., 0., 0.], [vec![0.], vec![1.]]),
        ],
        None,
    )
    .unwrap();
    BrirRoom::new(p, n).unwrap()
}

#[test]
fn mode3_room_exposes_fixed_early_late_partition_and_sync_default() {
    let room = discrete_pair(N);
    assert_eq!(T_MIX_FRAMES, 2_400);
    assert_eq!(room.t_mix_frames(), T_MIX_FRAMES);
    assert_eq!(room.late_mode(), LateTailMode::Synchronous);
    assert_eq!(room.late_overruns(), 0);
}

#[test]
fn background_late_mode_is_synchronous_alias_with_zero_overruns() {
    let taps = T_MIX_FRAMES + 1_200;
    let make_long_room = |block_frames: usize| {
        let mut left = vec![0.0_f32; taps];
        let mut right = vec![0.0_f32; taps];
        left[0] = 0.8;
        right[12] = 0.4;
        left[T_MIX_FRAMES - 1] = 0.25;
        right[T_MIX_FRAMES] = -0.25;
        left[taps - 1] = 0.15;
        right[taps - 1] = -0.1;
        let profile = PreparedBrir::from_emitters(
            vec![
                row(0, [-1., 0., 0.], [left, right]),
                row(1, [1., 0., 0.], [vec![0.], vec![1.]]),
            ],
            None,
        )
        .unwrap();
        BrirRoom::new(profile, block_frames).unwrap()
    };

    let pose = HeadPose::default();
    let total_frames = taps + 240;
    let mut signal = vec![0.0_f32; total_frames];
    signal[0] = 1.0;

    for block in [120, 64] {
        let mut sync_room = make_long_room(block);
        let mut bg_room = make_long_room(block);
        bg_room.set_late_mode(LateTailMode::Background);
        assert_eq!(bg_room.late_mode(), LateTailMode::Background);

        let mut sync_out = Vec::with_capacity(total_frames);
        let mut bg_out = Vec::with_capacity(total_frames);
        let mut offset = 0;
        while offset < total_frames {
            let end = (offset + block).min(total_frames);
            let n = end - offset;
            let srcs = [scene_harness::object_with(
                1,
                1,
                [-1., 0., 0.],
                &signal[offset..end],
            )];
            let scene = frame(n, &srcs, &[]);
            let mut out_sync = vec![[0.0_f32; 2]; n];
            let mut out_bg = vec![[0.0_f32; 2]; n];
            assert!(sync_room.process_scene(&scene, &pose, &mut out_sync));
            assert!(bg_room.process_scene(&scene, &pose, &mut out_bg));
            sync_out.extend_from_slice(&out_sync);
            bg_out.extend_from_slice(&out_bg);
            offset = end;
        }

        assert_eq!(
            bg_out, sync_out,
            "block={block}: Background mode must match Synchronous bit-for-bit across early and late tail"
        );
        assert!(bg_out[T_MIX_FRAMES][1].abs() > 1e-3);
        assert!(bg_out[taps - 1][0].abs() > 1e-3);
        assert_eq!(bg_room.late_overruns(), 0);

        bg_room.set_late_mode(LateTailMode::Synchronous);
        assert_eq!(bg_room.late_mode(), LateTailMode::Synchronous);
        assert_eq!(bg_room.late_overruns(), 0);
    }
}

#[test]
fn continuous_projection_has_unit_power_and_does_not_follow_a_reused_slot() {
    let mut room = discrete_pair(N);
    let x = [1.; N];
    let mut block = [[0.; 2]; N];
    let mut source = scene_harness::object_with(1, 7, [-1., 0., 0.], &x);
    let pose = HeadPose::default();
    assert!(room.process_scene(&frame(N, &[source], &[]), &pose, &mut block));
    assert!(block.iter().all(|&v| v == [1., 0.]));
    source.raw_xyz_m = [1., 0., 0.];
    assert!(room.process_scene(&frame(N, &[source], &[]), &pose, &mut block));
    for (i, &[l, r]) in block.iter().enumerate() {
        assert!((l * l + r * r - 1.).abs() < 5e-7);
        if i < 119 {
            assert!(l > 0. && r > 0. && (i == 0 || r > block[i - 1][1]));
        } else {
            assert_eq!([l, r], [0., 1.]);
        }
    }
    source.generation += 1;
    source.raw_xyz_m = [-1., 0., 0.];
    assert!(room.process_scene(&frame(N, &[source], &[]), &pose, &mut block));
    assert!(block.iter().all(|&v| v == [1., 0.]));
    // With two opposite speakers the projection of a 30-degree ray
    // onto the diameter divides it into quarters. Check both gains.
    source.raw_xyz_m = cartesian(30_f64.to_radians(), 0., 1.);
    source.generation += 1;
    assert!(room.process_scene(&frame(N, &[source], &[]), &pose, &mut block));
    let norm = 10_f32.sqrt();
    for [l, r] in block {
        assert!((l - 3. / norm).abs() < 2e-7 && (r - 1. / norm).abs() < 2e-7);
    }
}

#[test]
fn small_angle_slew_preserves_unit_power_and_exact_endpoint() {
    let mut room = discrete_pair(120);
    let x = [1.; 120];
    let mut block = [[0.; 2]; 120];
    let mut source = scene_harness::object_with(1, 7, cartesian(20_f64.to_radians(), 0., 1.), &x);
    let pose = HeadPose::default();
    assert!(room.process_scene(&frame(120, &[source], &[]), &pose, &mut block));
    // Small angular step (~2 deg, 1 - dot << 0.05) exercises the polynomial fast path.
    source.raw_xyz_m = cartesian(22_f64.to_radians(), 0., 1.);
    assert!(room.process_scene(&frame(120, &[source], &[]), &pose, &mut block));
    for (i, &[l, r]) in block.iter().enumerate() {
        assert!(
            (l * l + r * r - 1.).abs() < 5e-7,
            "small-angle slew sample {i} power drift: l={l} r={r}"
        );
    }
    let end_sample = block[119];
    // Next static block at the same target must match the exact t = 1.0 endpoint.
    assert!(room.process_scene(&frame(120, &[source], &[]), &pose, &mut block));
    assert_eq!(end_sample, block[0]);

    // Step right near the 0.05 threshold (~18 deg) also stays within 5e-7 unit power.
    source.raw_xyz_m = cartesian(40_f64.to_radians(), 0., 1.);
    assert!(room.process_scene(&frame(120, &[source], &[]), &pose, &mut block));
    for (i, &[l, r]) in block.iter().enumerate() {
        assert!(
            (l * l + r * r - 1.).abs() < 5e-7,
            "boundary-angle slew sample {i} power drift: l={l} r={r}"
        );
    }
    let boundary_end = block[119];
    assert!(room.process_scene(&frame(120, &[source], &[]), &pose, &mut block));
    assert_eq!(boundary_end, block[0]);
}

#[test]
fn validated_engine_path_handles_mixed_low_and_high_slot_ids_without_allocations() {
    let slot = std::sync::Arc::new(nsp_binaural::AtomicHeadPoseSlot::default());
    let room = BrirRoom::new(labelled_room(), 120).unwrap();
    let mut engine = BinauralEngine::with_brir(
        BinauralConfig {
            block_frames: 120,
            mode: BinauralMode::MeasuredControlRoomBrir,
            equal_loudness_match: false,
            ..BinauralConfig::reference()
        },
        std::sync::Arc::clone(&slot),
        room,
    )
    .unwrap();
    let x = [0.01_f32; 120];
    let mut sources = [scene_harness::object_with(1, 7, [1., 0., -1.], &x); 160];
    let beds = [
        BedSlice {
            channel: BedChannel::FrontLeft,
            pcm: &x,
        },
        BedSlice {
            channel: BedChannel::FrontRight,
            pcm: &x,
        },
    ];
    let mut l = [0.0_f32; 120];
    let mut r = [0.0_f32; 120];
    allocations::start();
    for i in 0..200 {
        slot.publish(yaw(i as f64 * 0.008));
        for (j, o) in sources.iter_mut().enumerate() {
            o.slot_id = if j % 2 == 0 {
                j as u32
            } else {
                0x7fff_ffff - j as u32
            };
            o.generation = (i / 25) as u64;
            o.raw_xyz_m = [j as f64 - 80., (i % 19) as f64 - 9., -1.];
        }
        let scene = SceneFrame {
            discontinuity: i % 67 == 0,
            ..frame(120, &sources[..160 - (i % 17)], &beds)
        };
        engine
            .process_block_timed(&scene, &mut l, &mut r, (i as u64 + 1) * 2_500_000, 0)
            .unwrap();
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    }
    allocations::assert_none();
}

#[test]
fn objects_translate_beds_only_rotate_and_coincidence_uses_world_front() {
    let mut room = discrete_pair(8);
    let x = [1.; 8];
    let mut out = [[0.; 2]; 8];
    let listener = HeadPose {
        flags: 3,
        pos_xyz_m: [1., 1., 0.],
        ..HeadPose::default()
    };
    // Finite front point seen to the left. A far front ray stays centred.
    let source = scene_harness::object_with(1, 7, [0., 0., -1.], &x);
    assert!(room.process_scene(&frame(8, &[source], &[]), &listener, &mut out));
    assert_eq!(out[0], [1., 0.]);
    let bed = BedSlice {
        channel: BedChannel::FrontCenter,
        pcm: &x,
    };
    assert!(room.process_scene(&frame(8, &[], &[bed]), &listener, &mut out));
    assert_eq!(out[0], [std::f32::consts::FRAC_1_SQRT_2; 2]);
    let turned = HeadPose {
        flags: 3,
        pos_xyz_m: listener.pos_xyz_m,
        ..yaw(FRAC_PI_2)
    };
    let at_head = scene_harness::object_with(1, 7, [1., 0., -1.], &x);
    room.reset();
    assert!(room.process_scene(&frame(8, &[at_head], &[]), &turned, &mut out));
    assert_eq!(out[0], [0., 1.]);
    room.reset();
    assert!(room.process_scene(&frame(8, &[], &[bed]), &turned, &mut out));
    assert_eq!(out[0], [0., 1.]);
}

#[test]
fn two_listener_orientations_resolve_the_same_ray_to_different_room_tails() {
    let p = PreparedBrir::from_bytes(include_bytes!("data/MRNE-MRE.sofa").to_vec(), None).unwrap();
    let impulses = p.emitters.clone();
    let mut room = BrirRoom::new(p, 120).unwrap();
    let mut x = [0.; 120];
    x[0] = 1.;
    // Both the static listener looking ahead and the listener turned
    // 90 degrees left see a speaker directly to their own left. These
    // are different physical loudspeakers in this two-orientation file.
    assert_eq!(room.responses(), &[(0, 0), (0, 1), (1, 0), (1, 1)]);
    for (pose, direction, index) in [
        (yaw(0.), [-1., 0., 0.], 2),
        (yaw(FRAC_PI_2), [0., 0., 1.], 1),
        (yaw(FRAC_PI_2), [-1., 0., 0.], 0),
        (yaw(0.), [0., 0., 1.], 3),
    ] {
        let mut got = [[0.; 2]; 120];
        let mut expected = [[0.; 2]; 120];
        reference(&mut expected, 0, &x, 1., &impulses[index].ir);
        let source = scene_harness::object_with(1, 7, direction, &x);
        room.reset();
        assert!(room.process_scene(&frame(120, &[source], &[]), &pose, &mut got));
        compare(&got, &expected);
    }
}

#[test]
fn rejected_blocks_do_not_publish_routes_or_erase_a_pending_reflection() {
    let mut ir = vec![0.; 700];
    ir[0] = 1.;
    ir[560] = 0.5;
    let p =
        PreparedBrir::from_emitters(vec![row(0, [0., 0., -1.], [ir.clone(), ir])], None).unwrap();
    let expected = p.emitters[0].ir[0][560];
    let mut room = BrirRoom::new(p, N).unwrap();
    let mut x = [0.; N];
    x[0] = 1.;
    let front = scene_harness::object_with(1, 7, [0., 0., -1.], &x);
    let valid = frame(N, std::slice::from_ref(&front), &[]);
    let pose = HeadPose::default();
    let mut out = [[0.; 2]; N];
    assert!(room.process_scene(&valid, &pose, &mut out));
    out.fill([9.; 2]);
    for invalid in [
        ObjectSlice {
            slot_id: 2,
            gain: f32::NAN,
            ..front
        },
        ObjectSlice {
            slot_id: 2,
            raw_xyz_m: [1e308, 0., 0.],
            ..front
        },
        ObjectSlice {
            slot_id: 2,
            pcm: &x[..N - 1],
            ..front
        },
        ObjectSlice {
            generation: 92,
            ..front
        },
    ] {
        let objects = [front, invalid];
        let faulty = SceneFrame {
            discontinuity: true,
            ..frame(N, &objects, &[])
        };
        assert!(!room.process_scene(&faulty, &pose, &mut out));
    }
    let bass = [BedSlice {
        channel: BedChannel::LowFrequency,
        pcm: &x,
    }];
    let duplicate = SceneFrame {
        lfe: Some(&x),
        ..frame(N, &[], &bass)
    };
    assert!(!room.process_scene(&duplicate, &pose, &mut out));
    assert!(!room.process_scene(&valid, &pose, &mut out[..N - 1]));
    assert!(out.iter().all(|&y| y == [9.; 2]));
    assert!(room.process_scene(&frame(N, &[], &bass), &pose, &mut out));
    for (i, sample) in out.iter().enumerate() {
        let target = if i == 560 - N { expected } else { 0. };
        assert!(sample.iter().all(|v| (v - target).abs() < 2e-6));
    }
    assert!(room.process_scene(&valid, &pose, &mut out));
    let clear = SceneFrame {
        discontinuity: true,
        lfe: Some(&x),
        ..frame(N, &[], &[])
    };
    assert!(room.process_scene(&clear, &pose, &mut out));
    assert!(out.iter().all(|&sample| sample == [0.; 2]));
}

#[test]
fn changing_scene_and_sized_sub_blocks_do_not_allocate_or_free() {
    let mut room = BrirRoom::new(labelled_room(), N).unwrap();
    let mut out = [[0.; 2]; N];
    let x = [0.01; N];
    let mut sources = [scene_harness::object_with(1, 7, [1., 0., -1.], &x); 160];
    allocations::start();
    for i in 0..1000 {
        let len = [127, 120, 480][i % 3];
        let pose = yaw(i as f64 * 0.01);
        for (j, o) in sources.iter_mut().enumerate() {
            o.slot_id = if j % 2 == 0 {
                j as u32
            } else {
                0x7fff_ffff - j as u32
            };
            o.generation = (i / 17) as u64;
            o.raw_xyz_m = [j as f64 - 80., i as f64 - 500., 1.];
            o.pcm = &x[..len];
        }
        let input = SceneFrame {
            discontinuity: i % 179 == 0,
            ..frame(len, &sources[..160 - i % 31], &[])
        };
        assert!(room.process_scene(&input, &pose, &mut out[..len]));
    }
    allocations::assert_none();
}

#[test]
fn named_impulcifer_back_bed_rotates_from_its_recorded_position() {
    // Generate a 32-bit float WAV with just BL and SL present, so the
    // packed emitter index is different from the physical pair number.
    let mut wav = Vec::new();
    let bytes = 16u32 * 4 * 8;
    wav.extend(b"RIFF");
    wav.extend((bytes + 36).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(3u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(48_000u32.to_le_bytes());
    wav.extend((64 * 48_000u32).to_le_bytes());
    wav.extend(64u16.to_le_bytes());
    wav.extend(32u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(bytes.to_le_bytes());
    for i in 0..8 {
        let mut channels = [0_f32; 16];
        if i == 0 {
            channels[8] = 1.;
            channels[13] = 1.;
            channels[6] = 100.;
        }
        for x in channels {
            wav.extend(x.to_le_bytes());
        }
    }
    let p = PreparedBrir::from_bytes(wav, None).unwrap();
    let mut room = BrirRoom::new(p, 8).unwrap();
    assert_eq!(room.responses(), &[(0, 3), (0, 5)]);
    let x = [1.; 8];
    let bl = BedSlice {
        channel: BedChannel::BackLeft,
        pcm: &x,
    };
    let mut got = [[0.; 2]; 8];
    assert!(room.process_scene(&frame(8, &[], &[bl]), &yaw(0.), &mut got));
    assert!((got[0][0] - 1.).abs() < 1e-6 && got[0][1].abs() < 1e-6);
    room.reset();
    assert!(room.process_scene(&frame(8, &[], &[bl]), &yaw(60_f64.to_radians()), &mut got));
    assert!((got[0][1] - 1.).abs() < 1e-6 && got[0][0].abs() < 1e-6);
}

#[test]
fn late_energy_affects_static_trim_without_altering_raw_gain() {
    // Equal integrated power. A comb of room echoes changes the pink
    // weighted energy, even if its first non-direct tap is past 1024.
    let gain = |sign: f32| {
        let mut h = vec![0.; 8200];
        h[0] = 0.1;
        h[4100] = 1.;
        h[4101] = sign;
        let p =
            PreparedBrir::from_emitters(vec![row(0, [0., 0., -1.], [h.clone(), h])], None).unwrap();
        let raw = p.gain;
        let room = BrirRoom::new(p, N).unwrap();
        let (trim, onset) = room.calibration();
        assert!(trim.is_finite() && trim > 0. && trim <= 10_f32.powf(6. / 20.));
        assert_eq!(onset, 0);
        (raw, trim)
    };
    let (a, low) = gain(1.);
    let (b, high) = gain(-1.);
    assert_eq!(a, b);
    assert!(low < high);
}

#[test]
fn dense_direction_reduction_preserves_all_available_bed_positions() {
    let mut emitters = labelled_room().emitters;
    for i in 0..70 {
        emitters.insert(
            0,
            row(
                100 + i,
                cartesian((i as f64 + 0.3) * 0.03, 0.37, 1.),
                [vec![0.5], vec![0.1]],
            ),
        );
    }
    let p = PreparedBrir::from_emitters(emitters, None).unwrap();
    let room = BrirRoom::new(p, N).unwrap();
    assert_eq!(room.responses().len(), nsp_binaural::nupols::MAX_CHANNELS);
    for i in 0..21 {
        assert!(room.responses().contains(&(0, i)));
    }
}

#[test]
fn dense_room_selection_preserves_headings_and_is_independent_of_file_order() {
    let raw =
        nsp_binaural::sofa::RoomProfile::from_bytes(include_bytes!("data/MRNE-MRE.sofa").to_vec())
            .unwrap();
    // More than one bank's worth of *unique* directions, repeated for
    // two listener headings. An angular-only selector loses a whole pose.
    let selected = |reverse: bool| {
        let mut columns = Vec::new();
        for measurement in 0..2 {
            for i in 0..34 {
                let az = std::f64::consts::TAU * i as f64 / 34.;
                columns.push(BrirEmitter {
                    measurement,
                    ..row(i, cartesian(az, 0., 1.), [vec![1.], vec![0.5]])
                });
            }
        }
        if reverse {
            columns.reverse();
        }
        let mut profile = PreparedBrir::from_emitters(columns, None).unwrap();
        profile.measurements = raw.measurements().to_vec();
        let room = BrirRoom::new(profile, N).unwrap();
        let mut ids = room.responses().to_vec();
        ids.sort_unstable();
        ids
    };
    let ids = selected(false);
    assert_eq!(ids, selected(true));
    assert_eq!(ids.len(), nsp_binaural::nupols::MAX_CHANNELS);
    for pose in 0..2 {
        assert!(ids.iter().any(|&(m, _)| m == pose));
    }
}

// Matched left/right pairs have separate arrival times. Thus merely
// averaging a near-pole ray to mono cannot satisfy the per-speaker checks.
fn planar_room(centre: bool, tilted: bool, reversed: bool) -> BrirRoom {
    let mut rows = Vec::new();
    for (pair, angle) in [30_f64, 90., 150.].into_iter().enumerate() {
        for ear in 0..2 {
            let mut h = [vec![0.; 4], vec![0.; 4]];
            h[ear][pair] = 1.;
            let az = (if ear == 0 { angle } else { -angle }).to_radians();
            let [x, _, z] = cartesian(az, 0., 1.);
            let ray = if tilted { [x, -z, 0.] } else { [x, 0., z] };
            rows.push(row(pair * 2 + ear, ray, h));
        }
    }
    if centre {
        let ray = if tilted { [0., 1., 0.] } else { [0., 0., -1.] };
        let c = vec![0., 0., 0., std::f32::consts::FRAC_1_SQRT_2];
        rows.push(row(6, ray, [c.clone(), c]));
    }
    if reversed {
        rows.reverse();
    }
    BrirRoom::new(PreparedBrir::from_emitters(rows, None).unwrap(), 8).unwrap()
}

#[test]
fn polar_rays_approach_the_measured_or_phantom_centre_from_both_sides() {
    let response = |room: &mut BrirRoom, ray| {
        let mut y = [[0.; 2]; 8];
        let x = [1., 0., 0., 0., 0., 0., 0., 0.];
        room.reset();
        assert!(room.process_scene(
            &frame(8, &[scene_harness::object_with(1, 7, ray, &x)], &[]),
            &HeadPose::default(),
            &mut y
        ));
        y
    };
    for centre in [false, true] {
        for tilted in [false, true] {
            let mut a = planar_room(centre, tilted, false);
            let mut b = planar_room(centre, tilted, true);
            for pole in [-1., 1.] {
                let ray = |x: f64, z: f64| if tilted { [x, -z, pole] } else { [x, pole, z] };
                allocations::start();
                let anchor = response(&mut a, ray(0., 0.));
                let tap = if centre { 3 } else { 0 };
                for ear in anchor[tap] {
                    assert!((ear - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
                }
                for x in [0., 1e-7, 0.1, 0.35, 0.55, 1.] {
                    let left = response(&mut a, ray(-x, x));
                    let other = response(&mut b, ray(-x, x));
                    let right = response(&mut a, ray(x, x));
                    let power = left.iter().flatten().map(|x| x * x).sum::<f32>();
                    assert!((power - 1.).abs() < 1e-6);
                    for i in 0..8 {
                        for ear in 0..2 {
                            let v = left[i][ear];
                            assert!((v - other[i][ear]).abs() < 1e-6);
                            assert!((v - right[i][1 - ear]).abs() < 1e-6);
                            if x <= 1e-7 {
                                assert!((v - anchor[i][ear]).abs() < 1e-6);
                            }
                        }
                    }
                }
                // Cross the pole with one continuous lease. Compare
                // instantaneous output on two differently ordered files,
                // including every overlap between the panning bases.
                a.reset();
                b.reset();
                let mut previous = [0.; 2];
                for step in -40..=40 {
                    let x = f64::from(step) * 0.005;
                    let source = scene_harness::object_with(1, 7, ray(x, x), &[1.; 8]);
                    let scene = frame(8, std::slice::from_ref(&source), &[]);
                    let (mut left, mut right) = ([[0.; 2]; 8], [[0.; 2]; 8]);
                    let pose = HeadPose::default();
                    assert!(a.process_scene(&scene, &pose, &mut left));
                    assert!(b.process_scene(&scene, &pose, &mut right));
                    for (sample, other) in left.iter().zip(right) {
                        for ear in 0..2 {
                            assert!((sample[ear] - other[ear]).abs() < 1e-6);
                            if step > -40 {
                                assert!((sample[ear] - previous[ear]).abs() < 0.02);
                            }
                        }
                        previous = *sample;
                    }
                }
                allocations::assert_none();
            }
        }
    }
}

#[test]
fn arbitrary_ray_inside_a_spherical_face_uses_three_speakers() {
    // Octahedral speaker bases are orthogonal, so the independent VBAP
    // solution is simply the normalised vector of axis projections.
    let axes = [
        [0., 0., -1.],
        [-1., 0., 0.],
        [0., 1., 0.],
        [0., 0., 1.],
        [1., 0., 0.],
        [0., -1., 0.],
    ];
    let emitters = axes
        .into_iter()
        .enumerate()
        .map(|(i, ray)| {
            let mut l = vec![0.; 16];
            let mut r = vec![0.; 16];
            l[i] = 1.;
            r[8 + i] = -0.5;
            row(i, ray, [l, r])
        })
        .collect();
    let p = PreparedBrir::from_emitters(emitters, None).unwrap();
    let g = f64::from(p.gain);
    let mut room = BrirRoom::new(p, 16).unwrap();
    let mut x = [0.; 16];
    x[0] = 1.;
    let mut got = [[0.; 2]; 16];
    let mut expected = [[0.; 2]; 16];
    let input = scene_harness::object_with(1, 7, [-4., 12., -3.], &x);
    for (i, coefficient) in [3., 4., 12.].into_iter().enumerate() {
        expected[i][0] = coefficient * g / 13.;
        expected[8 + i][1] = -0.5 * coefficient * g / 13.;
    }
    assert!(room.process_scene(&frame(16, &[input], &[]), &HeadPose::default(), &mut got));
    compare(&got, &expected);
}

// Compare the actual room against its original, unwindowed late response,
// with both clocks referred to the same recorded sample. Average spectra
// within each third-octave band before computing signed interaural coherence.
fn signed_ic(signal: &[[f32; 2]], fft: &dyn rustfft::Fft<f64>) -> [f64; 12] {
    let n = fft.len();
    assert!(signal.len() <= n);
    let [l, r] = [0, 1].map(|ear| {
        let mut z = vec![rustfft::num_complex::Complex64::default(); n];
        for (bin, sample) in z.iter_mut().zip(signal) {
            bin.re = f64::from(sample[ear]);
        }
        fft.process(&mut z);
        z
    });
    std::array::from_fn(|b| {
        let edge =
            |i: usize| (500. * 2_f64.powf(i as f64 / 3.) * n as f64 / 48_000.).ceil() as usize;
        let (mut ll, mut rr, mut lr) = (0., 0., 0.);
        for i in edge(b)..edge(b + 1) {
            ll += l[i].norm_sqr();
            rr += r[i].norm_sqr();
            lr += (l[i] * r[i].conj()).re;
        }
        lr / (ll * rr).sqrt()
    })
}

#[test]
#[ignore = "local SOFA Toolbox BRIR_CR1_KU_MICS_L.sofa via MERULA_TEST_SRIR_SOFA"]
fn external_wdr_room_reproduces_retained_directions_in_both_ears() {
    let raw =
        nsp_binaural::sofa::RoomProfile::load(&std::env::var("MERULA_TEST_SRIR_SOFA").unwrap())
            .unwrap();
    let p = PreparedBrir::from_room(&raw, None).unwrap();
    assert_eq!(p.emitters.len(), 360);
    assert_eq!(p.origin_shift_samples, 0.);
    let advance = p.removed_frames;
    // Start 50 ms after the first common arrival. End before any channel
    // starts its terminal 1 ms window. All directions use the same span.
    let start = p.onset + 2400;
    let end = p
        .emitters
        .iter()
        .flat_map(|e| e.ir.iter())
        .map(Vec::len)
        .min()
        .unwrap()
        - 48;
    assert!(end > start + 4800);
    let source = p.emitters.clone();
    let mut room = BrirRoom::new(p, N).unwrap();
    let rows = room.responses().to_vec();
    assert_eq!(rows.len(), 32);
    let frames = (room.tail_frames() + 1).div_ceil(N) * N;
    let mut x = [0.; N];
    x[0] = 1.;
    let mut peak = 0_f64;
    let fft = rustfft::FftPlanner::new().plan_fft_forward((end - start).next_power_of_two());
    let mut square = [0., 0.];
    let mut coverage = [0, 0];
    for r in &source {
        let mut got = vec![[0.; 2]; frames];
        let obj = scene_harness::object_with(1, 7, r.direction, &x);
        room.reset();
        for (i, out) in got.chunks_exact_mut(N).enumerate() {
            let objects = if i == 0 {
                std::slice::from_ref(&obj)
            } else {
                &[]
            };
            assert!(room.process_scene(&frame(N, objects, &[]), &HeadPose::default(), out));
        }
        let retained = rows.contains(&(r.measurement, r.emitter));
        if retained {
            let mut expected = vec![[0.; 2]; frames];
            reference(&mut expected, 0, &x[..1], 1., &r.ir);
            peak = peak.max(compare(&got, &expected));
        }
        let [l, r] = [0, 1].map(|ear| {
            let recorded = raw.response(r.measurement, ear, r.emitter).unwrap();
            assert_eq!(recorded.delay_samples, 0.);
            recorded.samples
        });
        let reference: Vec<_> = (start + advance..end + advance)
            .map(|i| [l[i], r[i]])
            .collect();
        let expected = signed_ic(&reference, fft.as_ref());
        let measured = signed_ic(&got[start..end], fft.as_ref());
        let index = usize::from(!retained);
        for (a, b) in measured.into_iter().zip(expected) {
            assert!(a.is_finite() && b.is_finite());
            coverage[index] += 1;
            square[index] += (a - b).powi(2);
        }
    }
    let rms = [0, 1].map(|i| (square[i] / f64::from(coverage[i])).sqrt());
    eprintln!(
        "WDR 360 measured directions, {} retained, {} frames/direction, peak error {peak:e}, original samples {}..{}, signed IC RMS (retained, interpolated) {rms:?}, coverage {coverage:?}",
        rows.len(),
        frames,
        start + advance,
        end + advance
    );
    assert_eq!(coverage, [32 * 12, 328 * 12]);
    // The retained positions implement the reference filters. Keep an
    // explicit ceiling for the interpolated directions as well. This catches
    // a regression where an interpolated WDR column is silently amplified
    // while the retained columns remain bit-for-bit correct.
    assert!(rms[0] < 1e-4);
    assert!(
        rms[1] < 0.03,
        "interpolated WDR signed-IC RMS exceeded the regression ceiling: {}",
        rms[1]
    );
}
