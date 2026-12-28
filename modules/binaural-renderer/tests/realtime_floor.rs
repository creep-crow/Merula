//! Real-time numeric floor regression. The callback must not feed IEEE-754
//! subnormals into FIR, HOA or ranking state on hosts without FTZ/DAZ.
use nsp_binaural::{
    BinauralConfig, BinauralEngine, DecoderMode, ObjectSlice, SceneFrame, cartesian,
};
use std::sync::Arc;

fn render(value: f32, gain: f32) -> Vec<f32> {
    const N: usize = 31;
    let mut cfg = BinauralConfig {
        block_frames: N,
        equal_loudness_match: false,
        ..Default::default()
    };
    cfg.hybrid.decoder = DecoderMode::MagLsPc;
    cfg.hybrid.externalization = 0.;
    cfg.hybrid.max_direct_objects = 1;
    let mut engine = BinauralEngine::new(cfg, Arc::default()).unwrap();
    let pcm = vec![value; N];
    let object = ObjectSlice {
        slot_id: 7,
        generation: 1,
        raw_xyz_m: cartesian(0.3, 0.1, 1.5),
        gain,
        pcm: &pcm,
    };
    let scene = SceneFrame {
        seq: 0,
        frames: N,
        discontinuity: false,
        objects: std::slice::from_ref(&object),
        beds: &[],
        lfe: None,
    };
    let mut left = vec![f32::NAN; N];
    let mut right = vec![f32::NAN; N];
    let mut all = Vec::new();
    for _ in 0..6 {
        engine.process_block(&scene, &mut left, &mut right).unwrap();
        all.extend(left.iter().copied());
        all.extend(right.iter().copied());
    }
    all
}

#[test]
fn subnormal_source_is_silenced_without_subnormal_output() {
    let output = render(f32::from_bits(1), 1.);
    assert!(output.iter().all(|&x| x == 0.));
    assert!(output.iter().all(|x| !x.is_subnormal()));
}

#[test]
fn normal_quiet_source_is_preserved_and_never_subnormal() {
    for value in [1e-20, 1e-30] {
        let output = render(value, 1.);
        assert!(output.iter().all(|x| x.is_finite() && !x.is_subnormal()));
        assert!(
            output.iter().any(|&x| x != 0.),
            "normal source {value:e} was lost"
        );
    }
}

#[test]
fn tiny_gain_is_flushed_before_object_ranking() {
    let output = render(1., f32::from_bits(1));
    assert!(output.iter().all(|&x| x == 0.));
    assert!(output.iter().all(|x| !x.is_subnormal()));
}
// A power-of-two change of input level must survive both FIR histories,
// source reclassification, direction updates and native HOA. At the
// quietest level an individual output can legitimately round to zero.
fn scaled_response(decoder: DecoderMode, level: f32, gain: f32, which: u8) -> Vec<f32> {
    use nsp_binaural::{BedChannel, BedSlice, HoaSceneSlice};
    const N: usize = 127;
    let mut cfg = BinauralConfig {
        block_frames: N,
        equal_loudness_match: false,
        ..Default::default()
    };
    cfg.hybrid.decoder = decoder;
    cfg.hybrid.externalization = 0.;
    cfg.hybrid.hoa_order = 4;
    cfg.hybrid.max_direct_objects = 1;
    let mut e = BinauralEngine::new(cfg.clone(), Arc::default()).unwrap();
    e.prepare_hoa_input().unwrap();
    let mut out = Vec::new();
    let (mut l, mut r) = ([0.; N], [0.; N]);
    for seq in 0..38 {
        if seq == 3 {
            cfg.hybrid.max_direct_objects = 0;
            assert!(e.update(&cfg));
        }
        let mut pcm = [0.; N];
        if seq < 28 {
            pcm[0] = level;
            pcm[126] = -level;
        }
        let obj = ObjectSlice {
            slot_id: 7,
            generation: 1,
            raw_xyz_m: cartesian(0.33 + 0.01 * (seq as f64), 0.2, 0.36),
            gain,
            pcm: &pcm,
        };
        let bed = BedSlice {
            channel: BedChannel::FrontRight,
            pcm: &pcm,
        };
        let field = HoaSceneSlice {
            order: 0,
            gain,
            channels: &[&pcm],
        };
        let scene = SceneFrame {
            seq,
            frames: N,
            discontinuity: false,
            objects: if which == 0 {
                std::slice::from_ref(&obj)
            } else {
                &[]
            },
            beds: if which == 1 {
                std::slice::from_ref(&bed)
            } else {
                &[]
            },
            lfe: None,
        };
        let fields = if which == 2 {
            std::slice::from_ref(&field)
        } else {
            &[]
        };
        e.process_block_with_hoa(&scene, fields, &mut l, &mut r)
            .unwrap();
        for x in l.iter().chain(&r) {
            assert!(x.is_finite() && !x.is_subnormal(), "unstable output {x:e}");
            out.push(*x);
        }
    }
    assert!(out.iter().any(|x| *x != 0.));
    assert!(out[37 * N * 2..].iter().all(|x| *x == 0.));
    out
}

#[test]
fn spatial_scale_preserves_weak_and_large_inputs_in_all_paths() {
    for decoder in [DecoderMode::BiMagLs, DecoderMode::MagLsPc] {
        for source in 0..3 {
            let reference = scaled_response(decoder, 1., 1., source);
            for (level, gain) in [
                (2.0_f32.powi(-98), 1.),
                (2.0_f32.powi(-120), 1.),
                (1e10, if source == 1 { 1. } else { -1e6 }),
            ] {
                let actual = scaled_response(decoder, level, gain, source);
                let scale = f64::from(level) * f64::from(gain);
                let error = reference
                    .iter()
                    .zip(&actual)
                    .map(|(r, x)| (f64::from(*r) - f64::from(*x) / scale).abs())
                    .fold(0., f64::max);
                eprintln!(
                    "{decoder:?} route={source} level={level:e} gain={gain:e} residual={error:e}"
                );
                let bound = 3.16e-6_f64.max(f64::from(f32::MIN_POSITIVE) / scale.abs());
                assert!(error <= bound);
            }
        }
    }
}
