//! Silent G1/G2 scene tests. The production profile and the full decoder
//! are used throughout, except where the supplied six-axis SOFA is explicit.
//! References consist of independent Cartesian harmonics, quadrature, and
//! time-domain sums of isolated static and moving responses. No decoder internals.
use nsp_binaural::*;
use std::{f64::consts::TAU, sync::Arc};

#[path = "support/phase1_moving.rs"]
mod phase1_moving;

const N: usize = 480;
const ERROR: f64 = 3.162_277_660_168_379e-6; // -110 dBFS
const H7: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/data/sadie-h7.sofa");
const CUSTOM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/phase0.sofa");
const DECODERS: [DecoderMode; 2] = [DecoderMode::MagLsPc, DecoderMode::BiMagLs];

fn dry(decoder: DecoderMode, order: u8, k: usize) -> BinauralConfig {
    let mut cfg = BinauralConfig {
        equal_loudness_match: false,
        ..Default::default()
    };
    cfg.hybrid.externalization = 0.;
    cfg.hybrid.max_direct_objects = k;
    cfg.hybrid.hoa_order = order;
    cfg.hybrid.decoder = decoder;
    cfg
}

fn frame<'a>(objects: &'a [ObjectSlice<'a>], beds: &'a [BedSlice<'a>]) -> SceneFrame<'a> {
    SceneFrame {
        seq: 0,
        frames: N,
        discontinuity: false,
        objects,
        beds,
        lfe: None,
    }
}

fn object(pcm: &[f32], raw_xyz_m: [f64; 3]) -> ObjectSlice<'_> {
    ObjectSlice {
        slot_id: 0,
        generation: 1,
        raw_xyz_m,
        gain: 1.,
        pcm,
    }
}

fn engine(cfg: BinauralConfig) -> BinauralEngine {
    BinauralEngine::new(cfg, Arc::default()).unwrap()
}

fn render(e: &mut BinauralEngine, scene: &SceneFrame<'_>) -> Vec<[f32; 2]> {
    let (mut l, mut r) = ([f32::NAN; N], [f32::NAN; N]);
    e.process_block(scene, &mut l, &mut r).unwrap();
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    l.into_iter().zip(r).map(|(l, r)| [l, r]).collect()
}

fn compare(actual: &[[f32; 2]], expected: &[[f64; 2]]) -> f64 {
    assert_eq!(actual.len(), expected.len());
    let mut peak = 0_f64;
    for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
        for ear in 0..2 {
            let residual = (f64::from(a[ear]) - b[ear]).abs();
            assert!(
                residual < ERROR,
                "frame {i} ear {ear}: {} vs {}, residual={residual:e}",
                a[ear],
                b[ear]
            );
            peak = peak.max(residual);
        }
    }
    peak
}

// Collect the complete response, including the release block. A second
// blank block must not uncover an unreported tail or a stale decoder state.
fn isolated(e: &mut BinauralEngine, xyz: [f64; 3], bed: Option<BedChannel>) -> Vec<[f32; 2]> {
    e.reset();
    let mut x = [0.; N];
    x[0] = 1.;
    let mut y = if let Some(channel) = bed {
        render(e, &frame(&[], &[BedSlice { channel, pcm: &x }]))
    } else {
        render(e, &frame(&[object(&x, xyz)], &[]))
    };
    assert!(
        y.iter().flatten().any(|v| v.abs() > 1e-3),
        "silent direction {xyz:?} {bed:?}"
    );
    y.extend(render(e, &frame(&[], &[])));
    assert!(
        render(e, &frame(&[], &[]))
            .iter()
            .flatten()
            .all(|&v| f64::from(v.abs()) < ERROR)
    );
    y
}

fn xyz(az: f64, el: f64) -> [f64; 3] {
    let (s, c) = az.to_radians().sin_cos();
    let (u, h) = el.to_radians().sin_cos();
    [-s * h, u, -c * h]
}

// ACN/SN3D in front/left/up coordinates. The explicit Cartesian form
// uses neither the renderer's Legendre recurrence nor its n3d_scale.
fn basis([right, u, back]: [f64; 3]) -> [f64; 25] {
    let (f, l) = (-back, -right);
    let (ff, ll, uu) = (f * f, l * l, u * u);
    let (s3, s5, s15, s35) = (3_f64.sqrt(), 5_f64.sqrt(), 15_f64.sqrt(), 35_f64.sqrt());
    let (c3, c5, c35) = (
        (3_f64 / 8.).sqrt(),
        (5_f64 / 8.).sqrt(),
        (35_f64 / 8.).sqrt(),
    );
    [
        1.,
        l,
        u,
        f,
        s3 * f * l,
        s3 * l * u,
        (3. * uu - 1.) / 2.,
        s3 * f * u,
        s3 * (ff - ll) / 2.,
        c5 * l * (3. * ff - ll),
        s15 * f * l * u,
        c3 * l * (5. * uu - 1.),
        u * (5. * uu - 3.) / 2.,
        c3 * f * (5. * uu - 1.),
        s15 * u * (ff - ll) / 2.,
        c5 * f * (ff - 3. * ll),
        s35 * f * l * (ff - ll) / 2.,
        c35 * l * u * (3. * ff - ll),
        s5 * f * l * (7. * uu - 1.) / 2.,
        c5 * l * u * (7. * uu - 3.),
        (35. * uu * uu - 30. * uu + 3.) / 8.,
        c5 * f * u * (7. * uu - 3.),
        s5 * (ff - ll) * (7. * uu - 1.) / 4.,
        c35 * f * u * (ff - 3. * ll),
        s35 * (ff * ff - 6. * ff * ll + ll * ll) / 8.,
    ]
}

// Five-point Gauss-Legendre in z, nine equispaced azimuths. Products
// through degree eight integrate exactly with these 45 directions.
fn quadrature(offset: f64) -> Vec<([f64; 3], f64)> {
    let mut grid = Vec::with_capacity(45);
    for (z, w) in [
        (-0.906_179_845_938_664_f64, 0.236_926_885_056_189),
        (-0.538_469_310_105_683, 0.478_628_670_499_366),
        (0., 0.568_888_888_888_889),
        (0.538_469_310_105_683, 0.478_628_670_499_366),
        (0.906_179_845_938_664, 0.236_926_885_056_189),
    ] {
        for i in 0..9 {
            let az = (i as f64 + offset) * TAU / 9.;
            let h = (1. - z * z).sqrt();
            grid.push(([-az.sin() * h, z, -az.cos() * h], w / 18.));
        }
    }
    grid
}

fn multiplicity(acn: usize) -> f64 {
    (2 * acn.isqrt() + 1) as f64
}

#[test]
fn g1_cartesian_basis_and_normalization_are_orthonormal_on_rotated_grids() {
    for offset in [0., 0.37] {
        let mut gram = [[0_f64; 25]; 25];
        for (p, w) in quadrature(offset) {
            // Inverse of the 120° cyclic rotation in tracker RFU coordinates.
            let point = [-p[2], p[0], -p[1]];
            let [az, el, r] = spherical(point);
            assert!((r - 1.).abs() < 1e-12);
            let reference = basis(point);
            let channels = hoa_bus::encode(az as f32, el as f32, 4);
            let normalized: [f64; 25] = std::array::from_fn(|i| {
                let value = f64::from(channels[i]);
                let scale = f64::from(hoa_bus::n3d_scale(i.isqrt() as u8));
                assert!((value - reference[i]).abs() < 1e-6, "ACN {i} at {point:?}");
                assert!((scale - multiplicity(i).sqrt()).abs() < 1e-6);
                value * scale
            });
            for (i, row) in gram.iter_mut().enumerate() {
                for (j, g) in row.iter_mut().enumerate() {
                    *g += w * normalized[i] * normalized[j];
                }
            }
        }
        for (i, row) in gram.iter().enumerate() {
            for (j, g) in row.iter().enumerate() {
                assert!(
                    (g - if i == j { 1. } else { 0. }).abs() < 1e-6,
                    "N3D Gram[{i},{j}]={g}"
                );
            }
        }
    }
}

#[test]
fn g1_combined_rotation_translation_and_bed_direction_agree_in_both_decoders() {
    for decoder in DECODERS {
        for k in [0, 1] {
            let cfg = dry(decoder, 4, k);
            let slot = Arc::new(AtomicHeadPoseSlot::new());
            let mut tracked = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
            let mut fixed = engine(cfg);
            let pose = HeadPose {
                quat_xyzw: [0.5; 4],
                pos_xyz_m: [1.25, -1.75, 0.375],
                timestamp_ns: 123,
                flags: 3,
            };
            assert!(slot.publish(pose));
            for (az, el, bed) in [
                (30., 0., BedChannel::FrontLeft),
                (90., 0., BedChannel::SideLeft),
                (-135., 45., BedChannel::TopBackRight),
                (45., -30., BedChannel::BottomFrontLeft),
                (180., 0., BedChannel::BackCenter),
            ] {
                let [x, y, z] = xyz(az, el);
                // The listener is translated in RFU, the source in Windows
                // right/up/back. Far objects and beds share a direction.
                let local = [-z, x, -y];
                let world = [2. * x + 1.25, 2. * y + 0.375, 2. * z + 1.75];
                let expected = isolated(&mut fixed, local.map(|v| 2. * v), None);
                let expected: Vec<_> = expected.iter().map(|pair| pair.map(f64::from)).collect();
                let rotated = isolated(&mut tracked, world, None);
                compare(&rotated, &expected);
                assert_eq!(tracked.pose_timestamp_ns(), 123);
                if k == 0 {
                    let rotated_bed = isolated(&mut tracked, [0.; 3], Some(bed));
                    compare(&rotated_bed, &expected);
                }
            }
        }
    }
}

#[test]
fn g1_coincident_object_uses_world_front_but_keeps_near_field_distance() {
    for decoder in DECODERS {
        let mut cfg = dry(decoder, 3, 0);
        let slot = Arc::new(AtomicHeadPoseSlot::new());
        let mut tracked = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
        let mut fixed = engine(cfg.clone());
        let s = std::f32::consts::FRAC_1_SQRT_2;
        for (order, radius, pose, point, side) in [
            (
                3,
                0.070,
                HeadPose {
                    quat_xyzw: [0., 0., s, s],
                    flags: 1,
                    ..Default::default()
                },
                [0.; 3],
                1.,
            ),
            (
                4,
                0.110,
                HeadPose {
                    quat_xyzw: [0., 0., -s, s],
                    pos_xyz_m: [1.25, -1.75, 0.375],
                    flags: 3,
                    ..Default::default()
                },
                [1.25, 0.375, 1.75],
                -1.,
            ),
        ] {
            assert!(slot.publish(pose));
            cfg.hybrid.hoa_order = order;
            cfg.hybrid.head_radius_m = radius;
            for k in [0, 1] {
                cfg.hybrid.max_direct_objects = k;
                let mut responses = Vec::new();
                for dvf in [false, true] {
                    cfg.hybrid.near_field_dvf = dvf;
                    assert!(tracked.update(&cfg) && fixed.update(&cfg));
                    // ±90° yaw puts world front on the right/left. The DVF
                    // saturates inside the head, so a 1 mm ray exercises the
                    // same distance response without the undefined direction.
                    let expected = isolated(&mut fixed, [side * 0.001, 0., 0.], None);
                    let actual = isolated(&mut tracked, point, None);
                    let expected: Vec<_> = expected.iter().map(|p| p.map(f64::from)).collect();
                    compare(&actual, &expected);
                    responses.push(actual);
                }
                let difference = responses[0]
                    .iter()
                    .flatten()
                    .zip(responses[1].iter().flatten())
                    .map(|(x, y)| (x - y).abs())
                    .fold(0_f32, f32::max);
                if k == 0 {
                    assert_eq!(difference, 0.);
                } else {
                    assert!(difference > 0.01, "missing near-field response");
                }
            }
        }
    }
}

#[test]
fn g1_coincident_object_keeps_front_and_proximity_ranking() {
    let mut e = engine(dry(DecoderMode::BiMagLs, 3, 1));
    let pcm = [0.2; N];
    // Both objects fall inside the ranking distance floor. A rear source
    // wins the slot tie if front emphasis or the zero distance is lost.
    let rear = object(&pcm, [0., 0., 0.125]);
    let front = ObjectSlice {
        slot_id: 1,
        ..object(&pcm, [0.; 3])
    };
    render(&mut e, &frame(&[rear, front], &[]));
    assert!(e.is_direct_object(1, 1));
    assert!(!e.is_direct_object(0, 1));
}

#[test]
fn g2_default_is_the_measured_h7_and_a_user_profile_overrides_it() {
    let mut cfg = BinauralConfig::default();
    assert!(!cfg.hybrid.reference && cfg.hybrid.near_field_dvf);
    assert_eq!(cfg.hybrid.decoder, DecoderMode::BiMagLs);
    cfg.hybrid.externalization = 0.;
    cfg.equal_loudness_match = false;
    let mut builtin = engine(cfg.clone());
    cfg.hybrid.sofa_path = Some(H7.to_owned());
    let mut from_disk = engine(cfg.clone());
    cfg.hybrid.sofa_path = Some(CUSTOM.to_owned());
    let mut custom = engine(cfg.clone());
    cfg.hybrid.reference = true;
    let mut explicit = engine(cfg);
    let mut analytic = engine(BinauralConfig::reference());
    for k in [1, 0] {
        let mut scalar = dry(DecoderMode::BiMagLs, 3, k);
        for e in [&mut builtin, &mut from_disk, &mut custom] {
            assert!(e.update(&scalar));
        }
        let mut reference = scalar.clone();
        reference.hybrid.reference = true;
        assert!(explicit.update(&reference));
        assert!(analytic.update(&reference));
        let p = [0., 0., -2.];
        let measured = isolated(&mut builtin, p, None);
        let loaded = isolated(&mut from_disk, p, None);
        let user = isolated(&mut custom, p, None);
        compare(
            &measured,
            &loaded
                .iter()
                .map(|pair| pair.map(f64::from))
                .collect::<Vec<_>>(),
        );
        assert!(
            measured.iter().any(|v| (v[0] - v[1]).abs() > 1e-4),
            "H7 was silently symmetrized"
        );
        assert!(
            measured
                .iter()
                .flatten()
                .zip(user.iter().flatten())
                .any(|(x, y)| (x - y).abs() > 0.01),
            "ignored user SOFA for K={k}"
        );
        // Exercise a direction whose 7:1 measured gain ratio and specified
        // delay cannot be mistaken for a symmetric analytical fallback.
        let p = [-2., 0., 0.];
        let lateral = isolated(&mut custom, p, None);
        let overridden = isolated(&mut explicit, p, None);
        let fallback = isolated(&mut analytic, p, None);
        compare(
            &lateral,
            &overridden
                .iter()
                .map(|v| v.map(f64::from))
                .collect::<Vec<_>>(),
        );
        assert!(
            lateral
                .iter()
                .flatten()
                .zip(fallback.iter().flatten())
                .any(|(a, b)| (a - b).abs() > 0.01),
            "substituted analytical profile for K={k}"
        );
        scalar.hybrid.decoder = DecoderMode::MagLsPc;
        assert!(
            !builtin.update(&scalar),
            "replaced a structural decoder on the render thread"
        );
    }
}

#[test]
fn g2_magls_every_acn_column_crosses_the_block_in_the_right_order() {
    // The analytical field is a finite SH sum, so rotating the quadrature
    // grid must reconstruct the same response. The H7 field also contains
    // 32 measured M/S modes outside the SH span. Use the identical set
    // of physical directions for that comparison so these contributions
    // are preserved. The individual prepared filters are checked separately
    // in support/phase1_h7_columns.rs.
    verify_magls_projection(BinauralConfig::reference(), 0.);
    verify_magls_projection(BinauralConfig::default(), 0.37);
}

fn verify_magls_projection(mut cfg: BinauralConfig, reference_offset: f64) {
    cfg.equal_loudness_match = false;
    cfg.hybrid.externalization = 0.;
    cfg.hybrid.max_direct_objects = 0;
    cfg.hybrid.decoder = DecoderMode::MagLsPc;
    for order in [3, 4] {
        let n = (order as usize + 1).pow(2);
        cfg.hybrid.hoa_order = order;
        let mut e = engine(cfg.clone());
        let mut columns = vec![vec![[0_f64; 2]; 2 * N]; n];
        for (direction, w) in quadrature(reference_offset) {
            let h = isolated(&mut e, direction.map(|x| 2. * x), None);
            let harmonics = basis(direction);
            for (i, column) in columns.iter_mut().enumerate() {
                let multiplier = w * multiplicity(i) * harmonics[i];
                for (v, x) in column.iter_mut().zip(&h) {
                    for ear in 0..2 {
                        v[ear] += multiplier * f64::from(x[ear]);
                    }
                }
            }
        }
        let grid = quadrature(0.37);
        let mut signals = vec![[0_f32; N]; grid.len()];
        let mut reference = vec![[0_f64; 2]; 3 * N];
        for (i, column) in columns.iter().enumerate() {
            let energy = column.iter().flatten().map(|v| v * v).sum::<f64>();
            assert!(energy > 1e-10, "silent ACN {i}, order {order}");
            for (time, sign) in [(i * 11, -0.5), (N - 1 - i * 7, 0.5)] {
                for (&(p, w), signal) in grid.iter().zip(&mut signals) {
                    signal[time] = (sign * w * multiplicity(i) * basis(p)[i]) as f32;
                }
                for (output, h) in reference[time..].iter_mut().zip(column) {
                    output[0] += sign * h[0];
                    output[1] += sign * h[1];
                }
            }
        }
        let sources: Vec<_> = grid
            .iter()
            .enumerate()
            .map(|(i, (p, _))| ObjectSlice {
                slot_id: sparse_id(i),
                ..object(&signals[i], p.map(|v| 2. * v))
            })
            .collect();
        e.reset();
        let mut actual = render(&mut e, &frame(&sources, &[]));
        assert_eq!(e.metrics().overflow_hoa_objects, 45);
        actual.extend(render(&mut e, &frame(&[], &[])));
        actual.extend(render(&mut e, &frame(&[], &[])));
        assert!(reference[N..].iter().flatten().any(|v| v.abs() > 1e-3));
        let residual = compare(&actual, &reference);
        let profile = if cfg.hybrid.reference {
            "analytical"
        } else {
            "H7"
        };
        eprintln!("{profile} {order}OA: {n} MagLS projections, peak residual {residual:e}");
    }
}

fn sparse_id(i: usize) -> u32 {
    // Include both ends of the valid ID domain. No allocation may scale
    // with the maximum ID and no packed host lane may alias another.
    if i == 0 {
        u32::MAX >> 1
    } else {
        ((i as u32 - 1) * 0x00c0_0001) & 0x7fff_ffff
    }
}

const BED_ANGLES: [(f64, f64); 22] = [
    (30., 0.),
    (-30., 0.),
    (0., 0.),
    (0., 0.),
    (90., 0.),
    (-90., 0.),
    (135., 0.),
    (-135., 0.),
    (45., 45.),
    (-45., 45.),
    (135., 45.),
    (-135., 45.),
    (45., -30.),
    (-45., -30.),
    (135., -30.),
    (-135., -30.),
    (180., 0.),
    (15., 0.),
    (-15., 0.),
    (0., 90.),
    (0., 45.),
    (180., 45.),
];

fn full_scene(decoder: DecoderMode, order: u8, count: usize) {
    let mut cfg = dry(decoder, order, 16);
    let mut e = engine(cfg.clone());
    let mut signals = vec![[0.; N]; 160 + count];
    for (i, x) in signals.iter_mut().enumerate() {
        let t = N - 1 - (173 * i) % N;
        x[t] = if i % 2 == 0 { 0.5 } else { -0.5 };
        x[(t + 31 + i % 89) % N] = -x[t];
    }
    let objects: Vec<_> = (0..160)
        .map(|i| ObjectSlice {
            slot_id: sparse_id(i),
            generation: u64::MAX - i as u64,
            // The 16 winners are scattered across the input order.
            gain: if i % 10 == 0 { 1. } else { -0.0625 },
            ..object(
                &signals[i],
                xyz((i * 41 % 360) as f64 - 180., (i * 67 % 141) as f64 - 70.).map(|v| 2. * v),
            )
        })
        .collect();
    let beds: Vec<_> = BedChannel::ALL
        .iter()
        .take(count)
        .enumerate()
        .map(|(i, &channel)| BedSlice {
            channel,
            pcm: &signals[160 + i],
        })
        .collect();
    let mut actual = render(&mut e, &frame(&objects, &beds));
    let metrics = e.metrics();
    assert_eq!(metrics.active_direct_objects, 16);
    assert_eq!(metrics.overflow_hoa_objects, 144);
    assert_eq!(metrics.active_bed_channels as usize, count - 1);
    for (i, o) in objects.iter().enumerate() {
        assert_eq!(
            e.is_direct_object(o.slot_id, o.generation),
            i % 10 == 0,
            "slot {}",
            o.slot_id
        );
    }
    let tail = e.tail_frames();
    for _ in 0..2 {
        actual.extend(render(&mut e, &frame(&[], &[])))
    }
    assert!((1..2 * N).contains(&tail));
    assert!(
        actual[N + tail..]
            .iter()
            .flatten()
            .all(|x| f64::from(x.abs()) < ERROR)
    );
    assert!(
        render(&mut e, &frame(&[], &[]))
            .iter()
            .flatten()
            .all(|x| f64::from(x.abs()) < ERROR)
    );

    // Reuse one prepared engine after hard resets. Static single-object
    // observations fix the reference independently of slot, bed, onset,
    // routing history, gain, polarity and partition alignment.
    let mut reference = vec![[0_f64; 2]; 3 * N];
    for budget in [0, 1] {
        cfg.hybrid.max_direct_objects = budget;
        assert!(e.update(&cfg));
        for (i, x) in signals.iter().enumerate() {
            if (i < 160 && i % 10 == 0) != (budget == 1) {
                continue;
            }
            if i == 163 {
                for (out, sample) in reference.iter_mut().zip(x) {
                    out[0] += f64::from(*sample);
                    out[1] += f64::from(*sample);
                }
                continue;
            }
            let (p, gain) = if i < 160 {
                (objects[i].raw_xyz_m, objects[i].gain)
            } else {
                let (az, el) = BED_ANGLES[i - 160];
                (xyz(az, el), 1.)
            };
            let h = isolated(&mut e, p, None);
            for (t, &sample) in x.iter().enumerate().filter(|(_, s)| **s != 0.) {
                for (out, y) in reference[t..].iter_mut().zip(&h) {
                    for ear in 0..2 {
                        out[ear] += f64::from(sample) * f64::from(gain) * f64::from(y[ear]);
                    }
                }
            }
        }
    }
    assert!(reference[N..].iter().flatten().any(|v| v.abs() > 0.05));
    let residual = compare(&actual, &reference);
    for ear in 0..2 {
        // The absolute bound above is relative to full scale. Also compare
        // L2 and peak errors with each ear's independent reference, including
        // the complete release. A louder opposite ear cannot mask a failure.
        let (mut signal_energy, mut error_energy) = (0., 0.);
        let (mut signal_peak, mut error_peak) = (0_f64, 0_f64);
        for (y, target) in actual.iter().zip(&reference) {
            let x = target[ear];
            let error = f64::from(y[ear]) - x;
            signal_energy += x * x;
            error_energy += error * error;
            signal_peak = signal_peak.max(x.abs());
            error_peak = error_peak.max(error.abs());
        }
        assert!(signal_energy > 0. && signal_peak > 0.);
        let relative_l2_db = 10. * (error_energy / signal_energy).log10();
        let relative_peak_db = 20. * (error_peak / signal_peak).log10();
        eprintln!(
            "{decoder:?} {order}OA 160 objects + {count} beds ear {ear}, \
             relative L2 {relative_l2_db:.3} dB, relative peak {relative_peak_db:.3} dB"
        );
        assert!(relative_l2_db < -110. && relative_peak_db < -110.);
        let dc = actual.iter().map(|pair| f64::from(pair[ear])).sum::<f64>() / actual.len() as f64;
        assert!(
            dc.abs() < ERROR,
            "{decoder:?} {order}OA ear {ear} DC={dc:e}"
        );
    }
    eprintln!("{decoder:?} {order}OA 160 objects + {count} beds: peak residual {residual:e}");
}

#[test]
fn g2_h7_full_scene_and_sparse_slots_match_direct_convolution_after_removal() {
    for decoder in DECODERS {
        for order in [3, 4] {
            for beds in [17, 22] {
                full_scene(decoder, order, beds);
            }
        }
    }
}

#[test]
fn g2_h7_short_block_release_matches_a_continuously_live_source() {
    // An absent slot must produce the same tail as a held slot fed zeros.
    // The near-field case also exercises the additional DVF history.
    for (k, p) in [(0, [-1.2, 0.3, -0.45]), (1, [-0.2, -0.1, 0.08])] {
        let mut cfg = dry(DecoderMode::BiMagLs, 4, k);
        let mut continuous = engine(cfg.clone());
        let mut x = [0.; N];
        x[0] = 0.5;
        let mut expected = Vec::new();
        for _ in 0..5 {
            let y = render(&mut continuous, &frame(&[object(&x, p)], &[]));
            expected.extend(y.iter().map(|v| v.map(f64::from)));
            x[0] = 0.;
        }
        assert!(expected.iter().flatten().any(|v| v.abs() > 0.01));
        for n in [1, 37, 128] {
            cfg.block_frames = n;
            let mut e = engine(cfg.clone());
            let mut input = vec![0.; n];
            input[n - 1] = 0.5;
            let objects = [object(&input, p)];
            let mut actual = Vec::new();
            let (mut l, mut r) = (vec![0.; n], vec![0.; n]);
            let mut tail = 0;
            while actual.len() < expected.len() + n {
                let first = actual.is_empty();
                let scene = SceneFrame {
                    frames: n,
                    ..frame(if first { &objects } else { &[] }, &[])
                };
                e.process_block(&scene, &mut l, &mut r).unwrap();
                if first {
                    tail = e.tail_frames();
                    assert!((1..expected.len()).contains(&tail));
                }
                actual.extend(l.iter().zip(&r).map(|(&a, &b)| [a, b]));
            }
            assert!(actual[..n - 1].iter().flatten().all(|&s| s == 0.));
            compare(&actual[n - 1..n - 1 + expected.len()], &expected);
            assert!(
                actual[n + tail..]
                    .iter()
                    .flatten()
                    .all(|s| f64::from(s.abs()) < ERROR)
            );
        }
    }
}

#[test]
fn g2_interrupted_handoff_drains_once_on_removal_or_generation_reuse() {
    // The same signal goes A -> B -> A -> B without completing a 60 ms
    // handoff. Stop mid-fade, while the direct, DVF and HOA filters can all
    // have pending arrivals. Compare release with a continuously live slot
    // receiving zeros, including a new generation at an unrelated position.
    for decoder in DECODERS {
        for n in [1, 31, 127, N] {
            let mut cfg = dry(decoder, 4, 1);
            cfg.block_frames = n;
            let mut engines: [_; 3] = std::array::from_fn(|_| engine(cfg.clone()));
            let mut output: [_; 3] = std::array::from_fn(|_| (vec![0.; n], vec![0.; n]));
            let mut x = vec![0.; n];
            let position = [-0.31, 0.17, 0.4];
            let mut t = 0;
            allocations::start();
            for (budget, span) in [(1, 480_usize), (0, 960), (1, 480), (0, 480)] {
                cfg.hybrid.max_direct_objects = budget;
                for e in &mut engines {
                    assert!(e.update(&cfg));
                }
                for _ in 0..span.div_ceil(n) {
                    for v in &mut x {
                        *v = 0.12 * (TAU * t as f64 / 6.).cos() as f32
                            + 0.07 * (TAU * t as f64 / 48.).sin() as f32;
                        t += 1;
                    }
                    let source = [object(&x, position)];
                    let scene = SceneFrame {
                        frames: n,
                        ..frame(&source, &[])
                    };
                    for (e, (l, r)) in engines.iter_mut().zip(&mut output) {
                        e.process_block(&scene, l, r).unwrap();
                        assert_eq!(e.is_direct_object(0, 1), budget == 1);
                    }
                }
            }
            x.fill(0.);
            let held = [object(&x, position)];
            let reused = [ObjectSlice {
                generation: 2,
                ..object(&x, [1.4, 0.8, -1.2])
            }];
            let branches: [&[ObjectSlice<'_>]; 3] = [&held, &[], &reused];
            let tail = engines[1].tail_frames();
            let mut peak = 0_f32;
            let mut err = 0_f64;
            for block in 0..=tail.div_ceil(n) + 1 {
                for ((e, (l, r)), objects) in engines.iter_mut().zip(&mut output).zip(branches) {
                    let scene = SceneFrame {
                        frames: n,
                        ..frame(objects, &[])
                    };
                    e.process_block(&scene, l, r).unwrap();
                }
                for i in 0..n {
                    let (l, r) = &output[0];
                    peak = peak.max(l[i].abs()).max(r[i].abs());
                    for (a, b) in &output[1..] {
                        for (y, expected) in [(a[i], l[i]), (b[i], r[i])] {
                            let residual = (f64::from(y) - f64::from(expected)).abs();
                            assert!(
                                residual < ERROR,
                                "{decoder:?}, {n} frames, tail {}: {residual:e}",
                                block * n + i
                            );
                            err = err.max(residual);
                            if block * n + i >= tail {
                                assert!(f64::from(y.abs()) < ERROR);
                            }
                        }
                    }
                }
            }
            allocations::assert_none();
            assert!(peak > 0.001);
            eprintln!(
                "{decoder:?} interrupted handoff, {n} frames: tail peak {peak:e}, residual {err:e}"
            );
        }
    }
}

#[test]
fn g2_old_magls_tail_survives_an_order_change_then_the_new_order_is_audible() {
    let mut cfg = dry(DecoderMode::MagLsPc, 3, 0);
    let mut changing = engine(cfg.clone());
    let mut unchanged = engine(cfg.clone());
    let mut x = [0.; N];
    x[N - 1] = -0.5;
    let sources = [object(&x, xyz(-67., 32.))];
    let pulse = frame(&sources, &[]);
    let blank = frame(&[], &[]);
    render(&mut changing, &pulse);
    render(&mut unchanged, &pulse);
    cfg.hybrid.hoa_order = 4;
    assert!(changing.update(&cfg));
    let tail = render(&mut changing, &blank);
    let prior = render(&mut unchanged, &blank);
    assert!(prior.iter().flatten().any(|v| v.abs() > 0.01));
    compare(
        &tail,
        &prior.iter().map(|y| y.map(f64::from)).collect::<Vec<_>>(),
    );
    for _ in 0..3 {
        render(&mut changing, &blank);
    }
    let mut fourth = engine(cfg);
    render(&mut changing, &pulse);
    render(&mut fourth, &pulse);
    let after = render(&mut changing, &blank);
    let target = render(&mut fourth, &blank);
    compare(
        &after,
        &target.iter().map(|y| y.map(f64::from)).collect::<Vec<_>>(),
    );
    assert!(
        target
            .iter()
            .flatten()
            .zip(prior.iter().flatten())
            .any(|(x, y)| (x - y).abs() > 1e-4)
    );
}

#[test]
fn g2_lfe_is_bit_exact_through_pose_and_order_edits_and_has_no_wet_tail() {
    let mut cfg = dry(DecoderMode::BiMagLs, 3, 0);
    cfg.hybrid.externalization = 1.;
    cfg.hybrid.rt60_mid_s = 0.1;
    let slot = Arc::new(AtomicHeadPoseSlot::new());
    let mut with = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
    let mut without = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
    let mut only = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
    let mut bass = [0.; N];
    bass[0] = 0.5;
    bass[N - 1] = -0.25;
    let bed = [BedSlice {
        channel: BedChannel::LowFrequency,
        pcm: &bass,
    }];
    let x: [f32; N] = std::array::from_fn(|i| 0.1 * (TAU * i as f64 / 48.).sin() as f32);
    let sources = [
        object(&x, [0.3, -0.1, -0.6]),
        ObjectSlice {
            slot_id: 111,
            ..object(&x, [0.4, 0.2, 1.3])
        },
    ];
    for b in 0..12 {
        let (s, c) = (0.09 * b as f32).sin_cos();
        assert!(slot.publish(HeadPose {
            quat_xyzw: [0., 0., s, c],
            flags: 1,
            ..Default::default()
        }));
        cfg.hybrid.hoa_order = 3 + ((b / 3) % 2) as u8;
        cfg.hybrid.max_direct_objects = (b / 4) % 2;
        for e in [&mut with, &mut without, &mut only] {
            assert!(e.update(&cfg))
        }
        let unfiltered = render(&mut only, &frame(&[], &bed));
        let signal = render(&mut without, &frame(&sources, &[]));
        let mut f = frame(&sources, &[]);
        if b % 2 == 0 {
            f.beds = &bed
        } else {
            f.lfe = Some(&bass)
        }
        let mixture = render(&mut with, &f);
        assert!(signal.iter().flatten().any(|v| v.abs() > 0.001));
        for i in 0..N {
            assert_eq!(unfiltered[i], [bass[i]; 2]);
            assert_eq!(mixture[i], signal[i].map(|s| s + bass[i]));
        }
    }
    for _ in 0..=only.tail_frames().div_ceil(N) {
        assert!(
            render(&mut only, &frame(&[], &[]))
                .iter()
                .all(|&x| x == [0.; 2])
        );
        assert_eq!(
            render(&mut with, &frame(&[], &[])),
            render(&mut without, &frame(&[], &[]))
        );
    }
}

#[test]
fn explicit_k_edits_can_overlap_three_live_cohorts_without_losing_winners() {
    // A starts direct. It is still fading out when B is demoted, and
    // neither group has drained when the third group takes priority.
    let mut cfg = dry(DecoderMode::BiMagLs, 3, 64);
    let mut e = engine(cfg.clone());
    let signal: [f32; N] = std::array::from_fn(|i| (i as f32 * 0.03).sin() * 0.0001);
    let mut group = (0..MAX_DYNAMIC_OBJECTS)
        .map(|i| ObjectSlice {
            slot_id: sparse_id(i),
            ..object(&signal, [0., 0., -1.])
        })
        .collect::<Vec<_>>();
    let (mut l, mut r) = ([0.; N], [0.; N]);
    let mut active = 64_usize;
    for (phase, (target_k, leader)) in [(64, 0), (0, 0), (64, 1), (0, 1), (64, 2)]
        .into_iter()
        .enumerate()
    {
        for (i, source) in group.iter_mut().enumerate() {
            source.gain = if i / 64 == leader {
                [1., 4., 16.][leader]
            } else {
                0.01
            };
        }
        cfg.hybrid.max_direct_objects = target_k;
        for step in 0..=32 {
            allocations::start();
            assert!(e.update(&cfg));
            e.process_block(&frame(&group, &[]), &mut l, &mut r)
                .unwrap();
            allocations::assert_none();
            let metrics = e.metrics();
            let next = metrics.active_direct_objects as usize;
            assert!(
                active.abs_diff(next) <= 2,
                "phase {phase} step {step}: {active} -> {next}"
            );
            assert_eq!(metrics.overflow_hoa_objects as usize, group.len() - next);
            assert!(l.iter().chain(&r).all(|x| x.is_finite()));
            assert!(l.iter().any(|x| x.abs() > 1e-6));
            active = next;
            if active == target_k {
                break;
            }
        }
        assert_eq!(active, target_k, "phase {phase}");
        if target_k > 0 {
            for src in group.iter().skip(leader * 64).take(64) {
                assert!(e.is_direct_object(src.slot_id, src.generation));
            }
        }
    }
    // All three cohorts can retire on the same boundary. The tail is
    // finite, audible once and cannot contaminate a fresh scene.
    let tail = render(&mut e, &frame(&[], &[]));
    assert!(tail.iter().flatten().any(|s| s.abs() > 1e-7));
    for _ in 0..=e.tail_frames().div_ceil(N) {
        render(&mut e, &frame(&[], &[]));
    }
    assert!(
        render(&mut e, &frame(&[], &[]))
            .iter()
            .flatten()
            .all(|s| *s == 0.)
    );
}

#[test]
fn ranked_bursts_keep_sounding_and_fill_vacancies_without_stale_ids() {
    for n in [127_usize, N] {
        for k in [4, 16, 32, 64] {
            let mut cfg = dry(DecoderMode::BiMagLs, 3, k);
            cfg.block_frames = n;
            let mut e = engine(cfg.clone());
            let signal = vec![0.001_f32; n];
            let mut group = (0..k * 2)
                .map(|i| ObjectSlice {
                    slot_id: sparse_id(i),
                    gain: if i < k { 1. } else { 0.01 },
                    ..object(&signal, [0., 0., -1.])
                })
                .collect::<Vec<_>>();
            let mut l = vec![0.; n];
            let mut r = l.clone();
            let mut push = |e: &mut BinauralEngine, group: &[ObjectSlice<'_>]| {
                let s = SceneFrame {
                    frames: n,
                    ..frame(group, &[])
                };
                e.process_block(&s, &mut l, &mut r).unwrap();
                assert!(l.iter().chain(&r).all(|v| v.is_finite()));
                assert!(l.iter().any(|v| v.abs() > 1e-6));
                let m = e.metrics();
                assert_eq!(
                    (m.active_direct_objects + m.overflow_hoa_objects) as usize,
                    group.len()
                );
                m.active_direct_objects as usize
            };
            for _ in 0..(6 * N).div_ceil(n) {
                assert_eq!(push(&mut e, &group), k);
            }
            for (i, x) in group.iter_mut().enumerate() {
                x.gain = if i < k { 0.01 } else { 8. + i as f32 * 0.1 };
            }
            let exchanges = k.div_ceil(16);
            // Overlap only the outer thirds of the 60 ms fades.
            // Never round a non-integral block count down.
            let period = (4 * N).div_ceil(n);
            let last = k.div_ceil(exchanges) - 1;
            for j in 0..=last * period {
                group.reverse();
                assert_eq!(push(&mut e, &group), k);
                let groups = 1 + j / period;
                let wanted = (exchanges * groups).min(k);
                for i in k..2 * k {
                    assert_eq!(
                        e.is_direct_object(sparse_id(i), 1),
                        i >= 2 * k - wanted,
                        "block={j} n={n} k={k} challenger={i}"
                    );
                }
            }
            // Retire the strongest direct voice during its hold and reuse
            // the slot for a quiet new generation. The vacant seat can be
            // filled immediately, and the retired generation must be gone.
            let id = sparse_id(2 * k - 1);
            let source = group.iter_mut().find(|x| x.slot_id == id).unwrap();
            source.generation = 2;
            source.gain = 0.;
            assert_eq!(push(&mut e, &group), k);
            assert!(!e.is_direct_object(id, 1) && !e.is_direct_object(id, 2));
            cfg.hybrid.max_direct_objects = 0;
            assert!(e.update(&cfg));
            let max_steps = (k * (N / 2)).div_ceil(n) + 2;
            let mut active = k;
            for _ in 0..max_steps {
                let next = push(&mut e, &group);
                assert!(next <= active && active.abs_diff(next) <= 2);
                active = next;
                if active == 0 {
                    break;
                }
            }
            assert_eq!(active, 0);
            cfg.hybrid.max_direct_objects = k;
            assert!(e.update(&cfg));
            for _ in 0..max_steps {
                let next = push(&mut e, &group);
                assert!(next >= active && active.abs_diff(next) <= 2);
                active = next;
                if active == k {
                    break;
                }
            }
            assert_eq!(active, k);
        }
    }
}

#[test]
fn competition_rechecks_challengers_before_the_next_admission() {
    // The runner-up at the first admission should not occupy a queue
    // position if a stronger object arrives during the competing fade.
    let signal = [0.001; N];
    for decoder in DECODERS {
        let mut e = engine(dry(decoder, 4, 2));
        let mut group: [_; 5] = std::array::from_fn(|i| ObjectSlice {
            slot_id: sparse_id(i),
            gain: if i < 2 { 1. } else { 0.01 },
            ..object(&signal, [0., 0., -1.])
        });
        for _ in 0..6 {
            render(&mut e, &frame(&group, &[]));
        }
        group[2].gain = 12.;
        group[3].gain = 10.;
        render(&mut e, &frame(&group, &[]));
        assert!(e.is_direct_object(sparse_id(2), 1));
        assert!(!e.is_direct_object(sparse_id(3), 1));
        group[4].gain = 32.;
        for step in 1..=4 {
            group.reverse();
            render(&mut e, &frame(&group, &[]));
            assert_eq!(e.metrics().active_direct_objects, 2);
            assert_eq!(e.metrics().overflow_hoa_objects, 3);
            assert!(e.is_direct_object(sparse_id(2), 1));
            assert!(!e.is_direct_object(sparse_id(3), 1));
            assert_eq!(e.is_direct_object(sparse_id(4), 1), step == 4);
        }
    }
}

#[test]
fn g2_sparse_slot_minimum_dwell_counts_samples_instead_of_blocks() {
    const BLOCK: usize = 137;
    let mut cfg = dry(DecoderMode::BiMagLs, 4, 1);
    cfg.block_frames = BLOCK;
    let mut e = engine(cfg);
    let signal = [0.04; BLOCK];
    let incumbent = ObjectSlice {
        slot_id: sparse_id(0),
        generation: u64::MAX,
        ..object(&signal, [1., 0., -1.])
    };
    let mut challenger = ObjectSlice {
        slot_id: sparse_id(1),
        gain: 0.1,
        ..object(&signal, [-1., 0., -1.])
    };
    for i in 0..50 {
        if i == 1 {
            challenger.gain = 8.;
        }
        let sources = if i % 2 == 0 {
            [incumbent, challenger]
        } else {
            [challenger, incumbent]
        };
        let scene = SceneFrame {
            frames: BLOCK,
            ..frame(&sources, &[])
        };
        e.process_block(&scene, &mut [0.; BLOCK], &mut [0.; BLOCK])
            .unwrap();
        if i * BLOCK < 6 * N {
            assert!(
                e.is_direct_object(incumbent.slot_id, incumbent.generation),
                "early eviction at block {i}"
            );
        } else if i == (6 * N).div_ceil(BLOCK) {
            assert!(
                e.is_direct_object(challenger.slot_id, challenger.generation),
                "still holding the weaker source after {} frames",
                i * BLOCK
            );
        }
    }
    assert!(e.is_direct_object(challenger.slot_id, challenger.generation));
    assert!(!e.is_direct_object(incumbent.slot_id, incumbent.generation));

    // After the hard hold has expired, one 2.85 ms silence must not
    // overwrite the incumbent's integrated energy with a zero score.
    e.reset();
    challenger.gain = 0.8;
    for i in 0..40 {
        let level = if i == 34 { 0. } else { 1. };
        let pair = [
            ObjectSlice {
                gain: level,
                ..incumbent
            },
            challenger,
        ];
        let scene = SceneFrame {
            frames: BLOCK,
            ..frame(&pair, &[])
        };
        e.process_block(&scene, &mut [0.; BLOCK], &mut [0.; BLOCK])
            .unwrap();
        assert!(e.is_direct_object(incumbent.slot_id, incumbent.generation));
    }

    // After a reset, equal-strength ties must not follow enumeration order.
    challenger.gain = incumbent.gain;
    let mut winner = None;
    for pair in [[incumbent, challenger], [challenger, incumbent]] {
        e.reset();
        let scene = SceneFrame {
            frames: BLOCK,
            ..frame(&pair, &[])
        };
        e.process_block(&scene, &mut [0.; BLOCK], &mut [0.; BLOCK])
            .unwrap();
        let current = pair
            .iter()
            .find(|o| e.is_direct_object(o.slot_id, o.generation))
            .unwrap()
            .slot_id;
        assert_eq!(*winner.get_or_insert(current), current);
    }
}

#[path = "support/allocations.rs"]
mod allocations;

#[test]
fn g2_no_heap_activity_on_full_h7_render_or_live_parameter_edits() {
    let x: [f32; N] = std::array::from_fn(|i| 0.001 * (TAU * i as f64 / 48.).sin() as f32);
    let beds = BedChannel::BED_8144.map(|channel| BedSlice { channel, pcm: &x });
    for decoder in DECODERS {
        let mut cfg = dry(decoder, 3, 16);
        let slot = Arc::new(AtomicHeadPoseSlot::new());
        let mut e = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
        let mut sources: Vec<_> = (0..160)
            .map(|i| {
                let p = xyz(i as f64 * 137., (i * 31 % 101) as f64 - 50.);
                let distance = if i % 7 == 0 { 0.32 } else { 1.4 };
                ObjectSlice {
                    slot_id: sparse_id(i),
                    gain: 1. + (i % 17) as f32 * 0.03,
                    ..object(&x, p.map(|v| v * distance))
                }
            })
            .collect();
        let (mut l, mut r) = ([0.; N], [0.; N]);
        let mut expected_k: Option<usize> = None;
        allocations::start();
        for b in 0..500 {
            cfg.hybrid.max_direct_objects = [16, 0, 32, 64][(b / 23) % 4];
            cfg.hybrid.hoa_order = 3 + ((b / 9) % 2) as u8;
            cfg.hybrid.head_radius_m = [0.070, 0.082, 0.0875, 0.096, 0.110][(b / 7) % 5];
            cfg.hybrid.near_field_dvf = b % 17 < 11;
            cfg.hybrid.externalization = if b % 43 < 20 { 0.4 } else { 0. };
            assert!(e.update(&cfg));
            let (s, c) = (0.015 * b as f32).sin_cos();
            assert!(slot.publish(HeadPose {
                quat_xyzw: [0., s, 0., c],
                flags: 3,
                pos_xyz_m: [0.05 * s, 0.08 * c, 0.],
                timestamp_ns: 1_000_000 + b as u64 * 10_000_000
            }));
            sources[b % 160].generation += 1;
            sources[b % 160].raw_xyz_m = xyz(b as f64 * 9., -33.);
            let mut scene = frame(&sources, &beds);
            scene.seq = b as u64;
            scene.discontinuity = b % 127 == 126;
            if scene.discontinuity {
                expected_k = None;
            }
            let target = cfg.hybrid.max_direct_objects;
            let next_k = match expected_k {
                None => target,
                Some(cur) => {
                    let step = cur.abs_diff(target).min(2);
                    if target > cur { cur + step } else { cur - step }
                }
            };
            expected_k = Some(next_k);
            e.process_block(&scene, &mut l, &mut r).unwrap();
            let m = e.metrics();
            assert_eq!(m.active_direct_objects + m.overflow_hoa_objects, 160);
            assert_eq!(m.active_direct_objects as usize, next_k);
            assert_eq!(m.active_bed_channels, 16);
            assert!(l.iter().chain(&r).all(|s| s.is_finite()));
            assert!(l.iter().chain(&r).any(|s| s.abs() > 1e-5));
            if b % 139 == 138 {
                e.reset();
                expected_k = None;
            }
        }
        allocations::assert_none();
    }
}

#[test]
fn object_power_preserves_sample_order_across_pairs_and_tail() {
    // These signals contain the same samples. Each quiet square is a
    // quarter-ulp at 1 in f64. Only the leading quiet run survives the
    // addition of the impulse in a left-to-right sum.
    let mut early = [2_f32.powi(-27); N];
    early[0] = 1.;
    let mut late = early;
    late.reverse();
    let point = [0., 0., -1.];
    let quiet = [0.; N];
    for decoder in DECODERS {
        let mut e = engine(dry(decoder, 3, 1));
        let mut group = [
            object(&early, point),
            ObjectSlice {
                slot_id: 1,
                ..object(&late, point)
            },
            ObjectSlice {
                slot_id: 2,
                ..object(&quiet, point)
            },
        ];
        for _ in 0..3 {
            let s = SceneFrame {
                discontinuity: true,
                ..frame(&group, &[])
            };
            render(&mut e, &s);
            assert!(e.is_direct_object(1, 1));
            assert!(!e.is_direct_object(0, 1));
            group.rotate_right(1);
        }
    }
}

#[test]
fn invalid_tail_object_cannot_commit_or_reset_the_scene() {
    let signal = [0.125_f32; N];
    let mut invalid = signal;
    invalid[N - 1] = f32::NAN;
    let voice = object(&signal, [0., 0., -1.]);
    let group = [
        voice,
        ObjectSlice {
            slot_id: 1,
            ..voice
        },
        ObjectSlice {
            slot_id: 2,
            pcm: &invalid,
            ..voice
        },
    ];
    let cfg = dry(DecoderMode::MagLsPc, 3, 1);
    let mut actual = engine(cfg.clone());
    let mut control = engine(cfg);
    for e in [&mut actual, &mut control] {
        render(e, &frame(&group[..2], &[]));
    }
    let rejected = SceneFrame {
        discontinuity: true,
        ..frame(&group, &[])
    };
    let mut left = [1.; N];
    let mut right = [-1.; N];
    allocations::start();
    let result = actual.process_block(&rejected, &mut left, &mut right);
    allocations::assert_none();
    assert_eq!(result, Err(BinauralError::NonFiniteInput));
    assert_eq!(left, [1.; N]);
    assert_eq!(right, [-1.; N]);
    assert!(actual.is_direct_object(0, 1));
    let after = frame(&[], &[]);
    assert_eq!(render(&mut actual, &after), render(&mut control, &after));
}
