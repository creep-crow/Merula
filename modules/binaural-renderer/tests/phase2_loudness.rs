//! The mode envelopes are observable before output processing. The separate
//! Measure-Phase2Loudness.py probe measures the DLL's post-limiter delivery
//! and reconstructs intersample peaks from each simulated device rate.
use nsp_binaural::{
    BedChannel, BedSlice, BinauralConfig, BinauralEngine,
    BinauralMode::{DynamicHybridSpatial, MeasuredControlRoomBrir, ReferenceCrossfeed},
    ObjectSlice, SceneFrame,
    brir::BrirRoom,
    brir_profile::{BrirEmitter, IMPULCIFER_BEDS, PreparedBrir},
    cartesian, metrics,
    room::MeasuredRoom,
};
use std::f64::consts::{FRAC_PI_2, TAU};

// With matching enabled this direct room has unit gain. Both modes therefore
// have the same transfer function for centred stereo, making a linear fade,
// a gain reset on reversal and any crossfaded LFE individually detectable.
struct Direct;
impl MeasuredRoom for Direct {
    fn tail_frames(&self) -> usize {
        0
    }
    fn reset(&mut self) {}
    fn process(&mut self, stereo: &mut [[f32; 2]]) {
        for sample in stereo.iter_mut().flatten() {
            *sample *= 0.625;
        }
    }
}

// A held-out room for the portable test. The release DLL probe independently
// decodes its own 4/16-channel WAV and measures with a second K-weighting meter.
fn synthetic_room() -> BrirRoom {
    let emitters = IMPULCIFER_BEDS
        .into_iter()
        .enumerate()
        .map(|(emitter, bed)| {
            let direction = bed.direction();
            let ir = [-1., 1.].map(|side| {
                let mut ear = vec![0.; 12289];
                let pan = direction[0] * side;
                let delay = ((1. - pan) * 13.).round() as usize;
                ear[delay] = (0.5 + 0.4 * pan).sqrt() as f32;
                ear[delay + 511 + 37 * emitter] = 0.2;
                ear[delay + 2111 + 73 * emitter] = -0.08;
                ear[delay + 9783] = 0.008;
                ear
            });
            BrirEmitter {
                direction,
                ir,
                measurement: 0,
                emitter,
            }
        })
        .collect();
    BrirRoom::new(PreparedBrir::from_emitters(emitters, None).unwrap(), 480).unwrap()
}

#[test]
fn g7_full_room_and_directional_brir_match_a_common_gated_programme() {
    const N: usize = 480;
    let mut engines = [
        ReferenceCrossfeed,
        DynamicHybridSpatial,
        MeasuredControlRoomBrir,
    ]
    .map(|mode| {
        let cfg = BinauralConfig {
            mode,
            ..Default::default()
        };
        if mode == MeasuredControlRoomBrir {
            BinauralEngine::with_brir(cfg, Default::default(), synthetic_room()).unwrap()
        } else {
            BinauralEngine::new(cfg, Default::default()).unwrap()
        }
    });
    let mut pcm: [Vec<[f32; 2]>; 3] = Default::default();
    let mut state = 0x37b9_562du32;
    let mut white = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state as i32 as f32) / i32::MAX as f32
    };
    let mut octaves = [[0.; 10]; 16];
    for b in 0..300 {
        let planes: [[f32; N]; 16] = std::array::from_fn(|ch| {
            std::array::from_fn(|i| {
                let j = (b * N + i + 1).trailing_zeros() as usize;
                if j < 10 {
                    octaves[ch][j] = white();
                }
                let x = (white() + octaves[ch].iter().sum::<f32>()) * 0.006;
                if (75..120).contains(&b) || b >= 220 {
                    0.
                } else {
                    x
                }
            })
        });
        let beds: Vec<_> = BedChannel::BED_714
            .into_iter()
            .enumerate()
            .filter(|(_, ch)| *ch != BedChannel::LowFrequency)
            .map(|(i, channel)| BedSlice {
                channel,
                pcm: &planes[i],
            })
            .collect();
        let objects = [21_f64, -49., 151., -102.]
            .into_iter()
            .enumerate()
            .map(|(i, az)| ObjectSlice {
                slot_id: i as u32,
                generation: 1,
                raw_xyz_m: cartesian(az.to_radians(), (i as f64 - 1.) * 0.23, 1.),
                gain: 1.,
                pcm: &planes[12 + i],
            })
            .collect::<Vec<_>>();
        let scene = SceneFrame {
            seq: b as u64,
            frames: N,
            discontinuity: false,
            objects: &objects,
            beds: &beds,
            lfe: None,
        };
        for (engine, out) in engines.iter_mut().zip(&mut pcm) {
            let mut l = [f32::NAN; N];
            let mut r = l;
            engine.process_block(&scene, &mut l, &mut r).unwrap();
            assert!(l.iter().chain(&r).all(|v| v.is_finite()));
            out.extend(l.into_iter().zip(r).map(|(l, r)| [l, r]));
        }
    }
    // The pause must contain genuine post-input energy on each room path.
    // A renderer silently falling back to crossfeed cannot pass this check.
    for (i, clip) in pcm.iter().enumerate() {
        let energy = clip[85 * N..90 * N]
            .iter()
            .flatten()
            .map(|v| f64::from(*v).powi(2))
            .sum::<f64>();
        assert_eq!(energy > 1e-8, i != 0, "mode {i}, pause energy {energy}");
    }
    let levels = pcm.each_ref().map(|x| metrics::integrated_lufs(x));
    assert!(
        levels
            .iter()
            .all(|x| x.is_finite() && (-60.0..0.0).contains(x))
    );
    let spread = levels.into_iter().fold(f64::NEG_INFINITY, f64::max)
        - levels.into_iter().fold(f64::INFINITY, f64::min);
    eprintln!("G7 48 kHz pre-limiter, full-room fixture {levels:?} LUFS, spread {spread:.6} LU");
    assert!(spread <= 0.5, "G7 spread {spread} LU");
}

#[test]
fn g7_twenty_ms_envelope_retargets_from_the_live_angle_and_adds_lfe_once() {
    const DURATION: usize = 960;
    const DELAY: usize = 48;
    const LEVEL: f32 = 0.125;
    for n in [480, 127] {
        let mut cfg = BinauralConfig {
            block_frames: n,
            mode: ReferenceCrossfeed,
            ..BinauralConfig::reference()
        };
        let mut renderer =
            BinauralEngine::with_room(cfg.clone(), Default::default(), Some(Box::new(Direct)))
                .unwrap();
        let input = vec![LEVEL; n];
        let beds = [BedChannel::FrontLeft, BedChannel::FrontRight].map(|channel| BedSlice {
            channel,
            pcm: &input,
        });
        let mut left = vec![0.; n];
        let mut right = vec![0.; n];
        let mut offset = 0;
        // Start and reverse after one block, finish the return, then let a
        // complete transition run. At 127 frames the endpoint is mid-block.
        let blocks = DURATION.div_ceil(n);
        let mut angle = 0.;
        for (mode, count) in [
            (ReferenceCrossfeed, 1),
            (MeasuredControlRoomBrir, 1),
            (ReferenceCrossfeed, blocks + 1),
            (MeasuredControlRoomBrir, blocks + 1),
        ] {
            cfg.mode = mode;
            assert!(renderer.update(&cfg));
            let initial = angle;
            let target = if mode == ReferenceCrossfeed {
                0.
            } else {
                FRAC_PI_2
            };
            for block in 0..count {
                let lfe: Vec<_> = (0..n)
                    .map(|i| (0.03 * (TAU * (offset + i) as f64 / 800.).cos()) as f32)
                    .collect();
                let frame = SceneFrame {
                    seq: (offset / n) as u64,
                    frames: n,
                    discontinuity: false,
                    objects: &[],
                    beds: &beds,
                    lfe: Some(&lfe),
                };
                renderer
                    .process_block(&frame, &mut left, &mut right)
                    .unwrap();
                for i in 0..n {
                    let t = block * n + i;
                    let u = ((t + 1) as f64 / DURATION as f64).min(1.);
                    angle = initial + (target - initial) * u;
                    // The first 48 frames of a newly activated delay line
                    // contain silence. During the reversal both stay warm.
                    let dry = if offset + i >= DELAY { angle.cos() } else { 0. };
                    let wet = if mode == MeasuredControlRoomBrir && t < DELAY {
                        0.
                    } else {
                        angle.sin()
                    };
                    let expected = f64::from(LEVEL) * (dry + wet) + f64::from(lfe[i]);
                    assert_eq!(left[i], right[i]);
                    assert!(
                        (f64::from(left[i]) - expected).abs() < 2e-7,
                        "{n}, {mode:?}, sample {t}: {} vs {expected}",
                        left[i]
                    );
                }
                assert_eq!(
                    renderer.metrics().mode_xfade_active,
                    initial != target && (block + 1) * n < DURATION
                );
                offset += n;
            }
        }
    }
}
