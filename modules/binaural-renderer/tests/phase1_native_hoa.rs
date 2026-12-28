//! Public, silent ACN/SN3D input checks against the measured H7 head.
//! Native fields carry no per-source delay or position. For a BiMagLS
//! session their output must match the single-bus MagLS-PC projection.
use nsp_binaural::{
    AtomicHeadPoseSlot, BedChannel, BedSlice, BinauralConfig, BinauralEngine, BinauralError,
    BinauralMode, DecoderMode, HeadPose, HoaSceneSlice, MAX_HOA_INPUT_PLANES, ObjectSlice,
    SceneFrame,
};
use std::sync::Arc;

#[path = "support/allocations.rs"]
mod allocations;

const N: usize = 127;
const EMPTY: SceneFrame<'static> = SceneFrame {
    seq: 0,
    frames: N,
    discontinuity: false,
    objects: &[],
    beds: &[],
    lfe: None,
};
const DECODERS: [DecoderMode; 2] = [DecoderMode::MagLsPc, DecoderMode::BiMagLs];
const LIMIT: f64 = 3.162_277_660_168_379e-6; // -110 dBFS
type Stereo = [[f32; N]; 2];

fn config(decoder: DecoderMode) -> BinauralConfig {
    let mut cfg = BinauralConfig {
        block_frames: N,
        equal_loudness_match: false,
        ..Default::default()
    };
    cfg.hybrid.externalization = 0.;
    cfg.hybrid.decoder = decoder;
    cfg.hybrid.max_direct_objects = 1;
    cfg.hybrid.hoa_order = 4;
    cfg
}

fn prepared(cfg: &BinauralConfig, slot: &Arc<AtomicHeadPoseSlot>) -> BinauralEngine {
    let mut e = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
    e.prepare_hoa_input().unwrap();
    e
}

fn render(e: &mut BinauralEngine, scene: &SceneFrame<'_>, fields: &[HoaSceneSlice<'_>]) -> Stereo {
    let mut out = [[f32::NAN; N]; 2];
    let [l, r] = &mut out;
    e.process_block_with_hoa(scene, fields, l, r).unwrap();
    assert!(out.iter().flatten().all(|x| x.is_finite()));
    out
}

fn signal(acn: usize, block: usize) -> [f32; N] {
    std::array::from_fn(|i| {
        let phase = (N * block + i) as f64 * (0.027 + acn as f64 * 0.013);
        phase.sin() as f32 * 0.04
    })
}

#[test]
fn interrupted_order_and_radius_fades_preserve_previous_arrivals() {
    // Three independent static decoders receive the mathematically weighted
    // inputs. The 960-frame fade is interrupted after 508 input samples.
    // A fourth-degree impulse issued one sample before that interruption
    // must still ring through even when only 3OA fields are accepted.
    const CHANGE: usize = 4 * N;
    let taper = |i: usize| {
        let t = (i as f64 / 960.).min(1.);
        0.5 - 0.5 * (std::f64::consts::PI * t).cos()
    };
    for decoder in DECODERS {
        let pose = Arc::default();
        let configs = [(3, 0.07), (4, 0.11), (3, 0.0875)].map(|(order, radius)| {
            let mut cfg = config(decoder);
            cfg.hybrid.hoa_order = order;
            cfg.hybrid.head_radius_m = radius;
            cfg
        });
        let mut engine = prepared(&configs[0], &pose);
        let mut statics = configs.each_ref().map(|c| prepared(c, &pose));
        render(&mut engine, &EMPTY, &[]);
        let mut worst = 0_f64;
        let mut old_peak = 0_f32;
        for block in 0..18 {
            if block == 0 || block == 4 {
                assert!(engine.update(&configs[if block == 0 { 1 } else { 2 }]));
            }
            let mut x = [0.; N];
            // Leave ACN 24 isolated at the interruption.
            if block == 3 || (5..14).contains(&block) {
                x[N - 1] = if block % 2 == 0 { 0.5 } else { -0.75 };
            }
            let order = if block < 4 { 4 } else { 3 };
            let pulse = |e: &mut BinauralEngine, samples: &[f32], n: u8| {
                let z = [0.; N];
                let mut acns = [&z[..]; 25];
                if block == 3 {
                    acns[24] = samples;
                } else {
                    acns[10] = samples;
                }
                render(
                    e,
                    &EMPTY,
                    &[HoaSceneSlice {
                        order: n,
                        gain: 1.,
                        channels: &acns[..(usize::from(n) + 1).pow(2)],
                    }],
                )
            };
            let actual = pulse(&mut engine, &x, order);
            let time = (block + 1) * N;
            let b = taper(time.min(CHANGE));
            let c = taper(time.saturating_sub(CHANGE));
            let weights = [(1. - b) * (1. - c), b * (1. - c), c];
            let mut expected = [[0_f64; N]; 2];
            for ((e, cfg), weight) in statics.iter_mut().zip(&configs).zip(weights) {
                let y = pulse(e, &x.map(|v| v * weight as f32), cfg.hybrid.hoa_order);
                for (sum, &value) in expected.iter_mut().flatten().zip(y.iter().flatten()) {
                    *sum += f64::from(value);
                }
            }
            for (&value, &reference) in actual.iter().flatten().zip(expected.iter().flatten()) {
                if block == 4 {
                    old_peak = old_peak.max(value.abs());
                }
                worst = worst.max((f64::from(value) - reference).abs());
            }
        }
        eprintln!("{decoder:?}, interrupted decoder fade residual {worst:e}, tail {old_peak:e}");
        assert!(old_peak > 1e-4 && worst < LIMIT);
    }
}

#[test]
fn world_fields_rotate_once_and_ignore_translation_through_live_edits() {
    // Evaluate every independent +/-m pair in f64 at each sample. Positive
    // head yaw reduces world azimuth. Displacement has no effect on a field.
    for decoder in DECODERS {
        let pose = Arc::new(AtomicHeadPoseSlot::new());
        let mut cfg = config(decoder);
        let mut fixed = config(DecoderMode::MagLsPc);
        let mut e = prepared(&cfg, &pose);
        let mut reference = prepared(&fixed, &Arc::default());
        let mut worst = 0_f64;
        let mut previous = 0.37;
        for block in 0..41 {
            let order = [4, 3, 4, 4, 3, 3, 3][(block / 2) % 7];
            let radius = [0.07, 0.0875, 0.11, 0.077, 0.103][(block / 3) % 5];
            for c in [&mut cfg, &mut fixed] {
                c.hybrid.hoa_order = order;
                c.hybrid.head_radius_m = radius;
            }
            assert!(e.update(&cfg));
            assert!(reference.update(&fixed));
            let yaw = 0.37 + 0.31 * block as f64;
            let (s, c) = (0.5 * yaw).sin_cos();
            assert!(pose.publish(HeadPose {
                quat_xyzw: [0., 0., s as f32, c as f32],
                pos_xyz_m: [0.11 * block as f32, -1.3, 2.5],
                flags: 3,
                timestamp_ns: block as u64 + 1,
            }));
            let world: [[f32; N]; 25] = std::array::from_fn(|i| signal(i, block));
            let mut local = world;
            for degree in 1..=4 {
                let center = degree * (degree + 1);
                for m in 1..=degree {
                    for i in 0..N {
                        let t = (i + 1) as f64 / N as f64;
                        let (s, c) = (m as f64 * (previous + (yaw - previous) * t)).sin_cos();
                        let a = f64::from(world[center - m][i]);
                        let b = f64::from(world[center + m][i]);
                        local[center - m][i] = (c * a - s * b) as f32;
                        local[center + m][i] = (s * a + c * b) as f32;
                    }
                }
            }
            let source_order = (block as u8 % 5).min(order);
            let width = (usize::from(source_order) + 1).pow(2);
            let field = HoaSceneSlice {
                order: source_order,
                gain: -0.47,
                channels: &world.each_ref().map(|x| &x[..])[..width],
            };
            let rotated = HoaSceneSlice {
                channels: &local.each_ref().map(|x| &x[..])[..width],
                ..field
            };
            let actual = render(&mut e, &EMPTY, &[field]);
            let expected = render(&mut reference, &EMPTY, &[rotated]);
            assert!(expected.iter().flatten().any(|x| x.abs() > 1e-4));
            for (x, y) in actual.iter().flatten().zip(expected.iter().flatten()) {
                worst = worst.max((f64::from(*x) - f64::from(*y)).abs());
            }
            previous = yaw;
        }
        eprintln!("{decoder:?}, order/radius/yaw residual {worst:e}");
        assert!(worst < LIMIT);
    }
}

#[test]
fn multiple_fields_share_a_block_with_direct_objects_beds_and_lfe() {
    for decoder in DECODERS {
        let cfg = config(decoder);
        let pose = Arc::default();
        let mut e = prepared(&cfg, &pose);
        let mut objects = BinauralEngine::new(cfg, pose.clone()).unwrap();
        let mut native = prepared(&config(DecoderMode::MagLsPc), &pose);
        let mut worst = 0_f64;
        for block in 0..19 {
            let (s, c) = (0.075 * block as f32).sin_cos();
            assert!(pose.publish(HeadPose {
                quat_xyzw: [s, 0., 0., c],
                flags: 1,
                ..Default::default()
            }));
            let a = signal(2, block);
            let b = signal(10, block);
            let bass = signal(4, block);
            let z = [0.; N];
            let mut acns = [&z[..]; 25];
            acns[24] = &a;
            acns[2] = &b;
            let fields = [
                HoaSceneSlice {
                    order: 4,
                    gain: 0.7,
                    channels: &acns,
                },
                HoaSceneSlice {
                    order: 1,
                    gain: -0.33,
                    channels: &[&a, &b, &z, &b],
                },
                HoaSceneSlice {
                    order: 0,
                    gain: 0.5,
                    channels: &[&a],
                },
            ];
            let sources = [
                ObjectSlice {
                    slot_id: 11,
                    generation: 1,
                    raw_xyz_m: [0.3, 0.2, -0.65],
                    gain: 0.8,
                    pcm: &a,
                },
                ObjectSlice {
                    slot_id: 32,
                    generation: 9,
                    raw_xyz_m: [-0.8, 0.2, 1.1],
                    gain: 0.2,
                    pcm: &b,
                },
            ];
            let beds = [
                BedSlice {
                    channel: BedChannel::BackLeft,
                    pcm: &a,
                },
                BedSlice {
                    channel: BedChannel::TopFrontRight,
                    pcm: &b,
                },
            ];
            let scene = SceneFrame {
                objects: &sources,
                beds: &beds,
                ..EMPTY
            };
            let mut dry = [[0.; N]; 2];
            let [l, r] = &mut dry;
            objects.process_block(&scene, l, r).unwrap();
            let mix = render(
                &mut e,
                &SceneFrame {
                    lfe: Some(&bass),
                    ..scene
                },
                &fields,
            );
            let acn = render(&mut native, &EMPTY, &fields);
            assert_eq!(e.metrics().active_direct_objects, 1);
            assert_eq!(e.metrics().overflow_hoa_objects, 1);
            assert_eq!(e.metrics().active_bed_channels, 2);
            assert!(dry.iter().flatten().any(|x| x.abs() > 1e-4));
            assert!(acn.iter().flatten().any(|x| x.abs() > 1e-4));
            for ear in 0..2 {
                for (i, &sub) in bass.iter().enumerate() {
                    let sum = f64::from(dry[ear][i]) + f64::from(acn[ear][i]) + f64::from(sub);
                    worst = worst.max((sum - f64::from(mix[ear][i])).abs());
                }
            }
        }
        eprintln!("{decoder:?}, mixed object/bed/field/LFE residual {worst:e}");
        assert!(worst < LIMIT);
    }
}

fn reject(
    engine: &mut BinauralEngine,
    scene: &SceneFrame<'_>,
    fields: &[HoaSceneSlice<'_>],
    error: BinauralError,
) {
    let (mut l, mut r) = ([0.123; N], [-0.456; N]);
    assert_eq!(
        engine.process_block_with_hoa(scene, fields, &mut l, &mut r),
        Err(error)
    );
    assert_eq!(l, [0.123; N]);
    assert_eq!(r, [-0.456; N]);
}

#[test]
fn malformed_native_frames_preserve_pending_audio_and_do_not_commit_a_reset() {
    use BinauralError::{InvalidFrameLength, InvalidScene, NonFiniteInput};
    for decoder in DECODERS {
        let cfg = config(decoder);
        let mut e = prepared(&cfg, &Arc::default());
        let mut clean = prepared(&cfg, &Arc::default());
        let mut x = [0.; N];
        x[N - 1] = 1.;
        let field = HoaSceneSlice {
            order: 0,
            gain: 1.,
            channels: &[&x],
        };
        assert_eq!(
            render(&mut e, &EMPTY, &[field]),
            render(&mut clean, &EMPTY, &[field])
        );
        let reset = SceneFrame {
            discontinuity: true,
            ..EMPTY
        };
        for order in [1, 4, 5, 255] {
            reject(
                &mut e,
                &reset,
                &[field, HoaSceneSlice { order, ..field }],
                InvalidScene,
            );
        }
        reject(
            &mut e,
            &reset,
            &[HoaSceneSlice {
                order: 5,
                channels: &[&x[..]; 36],
                ..field
            }],
            InvalidScene,
        );
        reject(
            &mut e,
            &reset,
            &[HoaSceneSlice {
                channels: &[],
                ..field
            }],
            InvalidScene,
        );
        reject(
            &mut e,
            &reset,
            &[HoaSceneSlice {
                channels: &[&x[..N - 1]],
                ..field
            }],
            InvalidFrameLength {
                expected: N,
                got: N - 1,
            },
        );
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.1e10] {
            let mut invalid = x;
            invalid[N - 1] = bad;
            reject(
                &mut e,
                &reset,
                &[
                    field,
                    HoaSceneSlice {
                        channels: &[&invalid],
                        ..field
                    },
                ],
                NonFiniteInput,
            );
            reject(
                &mut e,
                &reset,
                &[HoaSceneSlice { gain: bad, ..field }],
                NonFiniteInput,
            );
        }
        let fields = vec![field; MAX_HOA_INPUT_PLANES + 1];
        reject(&mut e, &reset, &fields, InvalidScene);
        let double_lfe = SceneFrame {
            lfe: Some(&x),
            beds: &[BedSlice {
                channel: BedChannel::LowFrequency,
                pcm: &x,
            }],
            ..reset
        };
        reject(&mut e, &double_lfe, &[field], InvalidScene);
        e.prepare_hoa_input().unwrap(); // repeated opt-in must not drop the impulse
        let mut peak = 0_f32;
        for _ in 0..=e.tail_frames().div_ceil(N) {
            let mut out = [[0.; N]; 2];
            let [l, r] = &mut out;
            clean.process_block(&EMPTY, l, r).unwrap();
            let observed = render(&mut e, &EMPTY, &[]);
            assert_eq!(observed, out);
            peak = peak.max(
                observed
                    .iter()
                    .flatten()
                    .map(|x| x.abs())
                    .fold(0., f32::max),
            );
        }
        assert!(peak > 0.01);
        assert_eq!(render(&mut e, &EMPTY, &[]), [[0.; N]; 2]);
        render(&mut e, &EMPTY, &fields[..MAX_HOA_INPUT_PLANES]);
        assert_eq!(render(&mut e, &reset, &[]), [[0.; N]; 2]);
    }
}

#[test]
fn required_preparation_and_unsupported_modes_fail_explicitly() {
    let x = signal(5, 0);
    let field = HoaSceneSlice {
        order: 4,
        gain: 1.,
        channels: &[&x[..]; 25],
    };
    let mut cfg = config(DecoderMode::BiMagLs);
    let mut e = BinauralEngine::new(cfg.clone(), Arc::default()).unwrap();
    reject(&mut e, &EMPTY, &[field], BinauralError::InvalidScene);
    e.prepare_hoa_input().unwrap();
    let actual = render(&mut e, &EMPTY, &[field]);
    assert!(actual.iter().flatten().any(|x| x.abs() > 1e-4));
    cfg.hybrid.hoa_order = 3;
    assert!(e.update(&cfg));
    reject(&mut e, &EMPTY, &[field], BinauralError::InvalidScene);
    cfg.hybrid.hoa_order = 4;
    cfg.mode = BinauralMode::ReferenceCrossfeed;
    assert!(e.update(&cfg));
    reject(&mut e, &EMPTY, &[field], BinauralError::InvalidScene);
    for _ in 0..10 {
        render(&mut e, &EMPTY, &[]);
    }
    assert!(!e.metrics().mode_xfade_active);
    reject(&mut e, &EMPTY, &[field], BinauralError::InvalidScene);
    cfg.mode = BinauralMode::DynamicHybridSpatial;
    assert!(e.update(&cfg));
    reject(&mut e, &EMPTY, &[field], BinauralError::InvalidScene);
    let reset = SceneFrame {
        discontinuity: true,
        ..EMPTY
    };
    assert_eq!(render(&mut e, &reset, &[field]), actual);
}

#[test]
fn native_stream_is_invariant_to_hop_and_callback_boundaries() {
    // Alternate input with ordinary empty calls. The same pulse position
    // straddles the left or right edge of different FFT and callback sizes.
    let mut reference = Vec::new();
    for decoder in DECODERS {
        for n in [4096, 480, 33, 32, 31, 17, 1] {
            let mut cfg = config(decoder);
            cfg.block_frames = n;
            let mut e = prepared(&cfg, &Arc::default());
            let frame = SceneFrame { frames: n, ..EMPTY };
            let mut x = vec![0.; n];
            let (mut l, mut r) = (vec![0.; n], vec![0.; n]);
            let mut observed = Vec::new();
            for start in (0..4096).step_by(n) {
                x.fill(0.);
                for (t, gain) in [
                    (0, 1.),
                    (31, -0.5),
                    (32, 0.7),
                    (479, 0.3),
                    (480, -0.4),
                    (3693, 0.8),
                ] {
                    if (start..start + n).contains(&t) {
                        x[t - start] = gain;
                    }
                }
                if x.iter().any(|&s| s != 0.) {
                    let field = HoaSceneSlice {
                        order: 4,
                        gain: -0.25,
                        channels: &[&x[..]; 25],
                    };
                    e.process_block_with_hoa(&frame, &[field], &mut l, &mut r)
                        .unwrap();
                } else {
                    e.process_block(&frame, &mut l, &mut r).unwrap();
                }
                observed.extend(l.iter().zip(&r).map(|(&a, &b)| [a, b]));
            }
            observed.truncate(4096);
            if reference.is_empty() {
                assert!(observed.iter().flatten().any(|x| x.abs() > 0.01));
                reference = observed;
            } else {
                for (x, y) in observed.iter().flatten().zip(reference.iter().flatten()) {
                    assert!(
                        f64::from((x - y).abs()) < LIMIT,
                        "{decoder:?} n={n} {x} vs {y}"
                    );
                }
            }
        }
    }
}

#[test]
fn prepared_mixed_render_and_live_edits_allocate_and_free_nothing() {
    let x = signal(1, 0);
    let planes = [&x[..]; 25];
    let beds = BedChannel::BED_8144.map(|channel| BedSlice { channel, pcm: &x });
    let objects: [ObjectSlice<'_>; 160] = std::array::from_fn(|i| ObjectSlice {
        slot_id: i as u32,
        generation: 1,
        raw_xyz_m: [0.05 * i as f64 - 4., 0., -1.],
        gain: 0.001,
        pcm: &x,
    });
    for decoder in DECODERS {
        let mut cfg = config(decoder);
        cfg.hybrid.max_direct_objects = 16;
        let pose = Arc::default();
        let mut e = prepared(&cfg, &pose);
        let (mut l, mut r) = ([0.; N], [0.; N]);
        allocations::start();
        for block in 0..64 {
            cfg.hybrid.hoa_order = 3 + (block / 5 % 2) as u8;
            cfg.hybrid.head_radius_m = [0.07, 0.081, 0.11][(block / 3) % 3];
            let count = (usize::from(cfg.hybrid.hoa_order) + 1).pow(2);
            let fields = [HoaSceneSlice {
                order: cfg.hybrid.hoa_order,
                gain: 0.2,
                channels: &planes[..count],
            }];
            assert!(e.update(&cfg));
            let (s, c) = (block as f32 * 0.012).sin_cos();
            assert!(pose.publish(HeadPose {
                quat_xyzw: [0., s, 0., c],
                flags: 1,
                ..Default::default()
            }));
            let scene = SceneFrame {
                objects: &objects,
                beds: &beds,
                discontinuity: block == 31,
                ..EMPTY
            };
            e.process_block_with_hoa(&scene, &fields, &mut l, &mut r)
                .unwrap();
            assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        }
        allocations::assert_none();
    }
}
