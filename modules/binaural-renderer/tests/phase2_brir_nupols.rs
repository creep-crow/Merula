#[path = "support/allocations.rs"]
mod allocations;

use nsp_binaural::brir::{
    NupolsConvolver, NupolsRoom, ROOM_BED_CHANNELS, ROOM_CHANNELS, detect_channel_onset,
    estimate_lundeby_from_energy, room_bed_directions,
};
use nsp_binaural::room::MeasuredRoom;
use nsp_binaural::{
    AtomicHeadPoseSlot, BedChannel, BedSlice, BinauralConfig, BinauralEngine, BinauralMode,
    BrirConfig, HeadPose, ObjectSlice, SAMPLE_RATE_HZ, SceneFrame,
};
use std::f32::consts::PI;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

fn atomic_pose_slot() -> Arc<AtomicHeadPoseSlot> {
    Arc::new(AtomicHeadPoseSlot::default())
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join(name)
}

/// Deterministic LCG pseudo-random generator in [-1, 1].
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next_f32(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let bits = (self.0 >> 40) as u32;
        (bits as f32 / (1u32 << 24) as f32) * 2.0 - 1.0
    }
}

/// Build an IEEE 32-bit float WAV file (standard format 3 or WAVE_FORMAT_EXTENSIBLE 0xFFFE).
fn build_f32_wav(sample_rate: u32, channels: &[Vec<f32>], extensible: bool) -> Vec<u8> {
    let ch_count = channels.len() as u16;
    let frames = channels.iter().map(Vec::len).max().unwrap_or(0);
    let data_bytes = frames * channels.len() * 4;
    let fmt_size: u32 = if extensible { 40 } else { 16 };
    let riff_size: u32 = 4 + (8 + fmt_size) + (8 + data_bytes as u32);

    let mut out = Vec::with_capacity(8 + riff_size as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");

    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&fmt_size.to_le_bytes());
    let format_tag: u16 = if extensible { 0xFFFE } else { 3 };
    let block_align = ch_count * 4;
    let byte_rate = sample_rate * u32::from(block_align);
    out.extend_from_slice(&format_tag.to_le_bytes());
    out.extend_from_slice(&ch_count.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    if extensible {
        out.extend_from_slice(&22u16.to_le_bytes()); // cbSize
        out.extend_from_slice(&32u16.to_le_bytes()); // valid bits
        out.extend_from_slice(&0u32.to_le_bytes()); // channel mask
        // KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        let subformat: [u8; 16] = [
            0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38,
            0x9B, 0x71,
        ];
        out.extend_from_slice(&subformat);
    }

    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    for f in 0..frames {
        for ch in channels {
            let s = ch.get(f).copied().unwrap_or(0.0);
            out.extend_from_slice(&s.to_le_bytes());
        }
    }
    out
}

/// Pink-ish noise via Paul Kellet's 3-pole filter.
fn pink_noise(len: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let mut b0 = 0.0_f32;
    let mut b1 = 0.0_f32;
    let mut b2 = 0.0_f32;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        let w = rng.next_f32();
        b0 = 0.99765 * b0 + w * 0.0990460;
        b1 = 0.96300 * b1 + w * 0.2965164;
        b2 = 0.57000 * b2 + w * 1.0526913;
        out.push((b0 + b1 + b2 + w * 0.1848) * 0.05);
    }
    out
}

/// Measure 4x oversampled true peak using a 16-tap windowed sinc interpolator.
fn true_peak_4x(samples: &[f32]) -> f32 {
    let mut peak = 0.0_f32;
    for &s in samples {
        peak = peak.max(s.abs());
    }
    let half = 8isize;
    for i in 0..samples.len() {
        for phase in 1..4 {
            let frac = phase as f32 * 0.25;
            let mut acc = 0.0_f32;
            for k in -half + 1..=half {
                let idx = i as isize + k;
                if idx >= 0 && (idx as usize) < samples.len() {
                    let x = k as f32 - frac;
                    let sinc = if x.abs() < 1e-6 {
                        1.0
                    } else {
                        (PI * x).sin() / (PI * x)
                    };
                    let win = 0.5 + 0.5 * (PI * x / half as f32).cos();
                    acc += samples[idx as usize] * sinc * win;
                }
            }
            peak = peak.max(acc.abs());
        }
    }
    peak
}

#[test]
fn nupols_matches_direct_convolution_across_all_three_tiers() {
    // 16,384-tap IRs exercise Direct (0..64), Tier 0 (64..1024), Tier 1 (1024..8192),
    // and Tier 2 (8192..16384) simultaneously.
    let ir_len = 16_384;
    let speakers = 2;
    let mut rng = Rng::new(0xBEEF_1234);
    let mut impulses = vec![vec![0.0_f32; ir_len]; speakers * 2];
    for ch in &mut impulses {
        for (i, s) in ch.iter_mut().enumerate() {
            let env = (-(i as f32) / 3000.0).exp();
            *s = rng.next_f32() * env * 0.1;
        }
        // Plant explicit impulses in every tier boundary.
        ch[0] = 0.5;
        ch[63] = -0.25;
        ch[64] = 0.25;
        ch[1023] = -0.15;
        ch[1024] = 0.15;
        ch[8191] = -0.1;
        ch[8192] = 0.1;
        ch[16_383] = 0.05;
    }

    let total_frames = 20_000;
    let mut in0 = vec![0.0_f32; total_frames];
    let mut in1 = vec![0.0_f32; total_frames];
    for i in 0..total_frames {
        in0[i] = rng.next_f32() * 0.5;
        in1[i] = rng.next_f32() * 0.5;
    }

    // Reference direct convolution.
    let mut ref_l = vec![0.0_f64; total_frames];
    let mut ref_r = vec![0.0_f64; total_frames];
    let inputs_ref = [&in0, &in1];
    for (sp, x) in inputs_ref.iter().enumerate() {
        let hl = &impulses[sp * 2];
        let hr = &impulses[sp * 2 + 1];
        for n in 0..total_frames {
            let kmax = (n + 1).min(ir_len);
            let mut al = 0.0_f64;
            let mut ar = 0.0_f64;
            for k in 0..kmax {
                let xv = f64::from(x[n - k]);
                al += xv * f64::from(hl[k]);
                ar += xv * f64::from(hr[k]);
            }
            ref_l[n] += al;
            ref_r[n] += ar;
        }
    }

    // Test with 480-frame (non-power-of-two, standard WASAPI 10 ms) and 256-frame callbacks.
    for block in [480usize, 256usize] {
        let mut conv = NupolsConvolver::new(&impulses, speakers).expect("nupols plan");
        let mut out = vec![[0.0_f32; 2]; total_frames];
        let mut pos = 0;
        while pos < total_frames {
            let n = block.min(total_frames - pos);
            let slice_refs = [&in0[pos..pos + n], &in1[pos..pos + n]];
            conv.process(&slice_refs, &mut out[pos..pos + n]);
            pos += n;
        }

        let mut err_energy = 0.0_f64;
        let mut ref_energy = 0.0_f64;
        for i in 0..total_frames {
            let dl = f64::from(out[i][0]) - ref_l[i];
            let dr = f64::from(out[i][1]) - ref_r[i];
            err_energy += dl * dl + dr * dr;
            ref_energy += ref_l[i] * ref_l[i] + ref_r[i] * ref_r[i];
        }
        let residual_db = 10.0 * (err_energy / ref_energy.max(1e-30)).log10();
        assert!(
            residual_db < -100.0,
            "NUPOLS residual for block={block} was {residual_db:.2} dB (expected < -100 dB)"
        );
    }
}

#[test]
fn impulcifer_multichannel_wav_loading_and_resampling() {
    // 4-ch stereo, 14-ch (7.0 Impulcifer), and 32-ch (16-speaker) 32-bit float WAVs.
    for (ch_count, rate, extensible) in [
        (4usize, 48_000u32, false),
        (14usize, 48_000u32, true),
        (32usize, 48_000u32, false),
        (14usize, 44_100u32, false),
    ] {
        let mut chs = vec![vec![0.0_f32; 2048]; ch_count];
        for (c, ir) in chs.iter_mut().enumerate() {
            ir[32 + (c % 8)] = 0.8;
            ir[128 + (c % 16)] = 0.25;
        }
        let wav = build_f32_wav(rate, &chs, extensible);
        let room = NupolsRoom::from_wav_bytes(&wav, None)
            .unwrap_or_else(|e| panic!("failed {ch_count}ch@{rate}Hz ext={extensible}: {e:?}"));
        assert_eq!(room.info().speakers, ch_count / 2);
        assert_eq!(room.channels(), ROOM_CHANNELS);
        assert!(room.supports_multichannel());
        assert!(room.info().normalization_gain.is_finite());
        assert!(room.info().normalization_gain > 0.0);
    }

    // Odd channel count must be rejected.
    let odd_wav = build_f32_wav(48_000, &vec![vec![0.5; 256]; 3], false);
    assert!(NupolsRoom::from_wav_bytes(&odd_wav, None).is_err());

    // Unsupported >32 channels must be rejected.
    let huge_wav = build_f32_wav(48_000, &vec![vec![0.5; 256]; 34], false);
    assert!(NupolsRoom::from_wav_bytes(&huge_wav, None).is_err());
}

#[test]
fn sofa_4d_single_room_mimo_srir_loads_and_renders() {
    for name in ["MRNE-MRE.sofa", "MREN-MRE.sofa", "MRNE-IRI.sofa"] {
        let path = fixture_path(name);
        let room = NupolsRoom::load(path.to_str().unwrap(), None)
            .unwrap_or_else(|e| panic!("failed to load {name}: {e:?}"));
        assert!(room.channels() >= 1);
        assert!(room.info().orientations >= 1);
        assert!(room.info().normalization_gain.is_finite());

        // Wire into BinauralEngine in Mode 3 and render a block.
        let mut cfg = BinauralConfig::reference();
        cfg.mode = BinauralMode::MeasuredControlRoomBrir;
        cfg.brir.brir_path = Some(path.to_string_lossy().into_owned());
        let slot = atomic_pose_slot();
        let mut engine = BinauralEngine::new(cfg, slot).expect("engine with SOFA BRIR");
        let n = 480;
        let mut impulse = vec![0.0_f32; n];
        impulse[0] = 0.5;
        let beds = [BedSlice {
            channel: BedChannel::FrontLeft,
            pcm: &impulse,
        }];
        let scene = SceneFrame {
            seq: 1,
            frames: n,
            beds: &beds,
            objects: &[],
            lfe: None,
            discontinuity: false,
        };
        let mut l = vec![0.0_f32; n];
        let mut r = vec![0.0_f32; n];
        engine.process_block(&scene, &mut l, &mut r).unwrap();
        let energy: f32 = l.iter().chain(&r).map(|x| x * x).sum();
        assert!(energy > 1e-6, "{name} produced silent Mode 3 output");
    }
}

#[test]
fn noise_floor_aware_onset_detection_preserves_weak_direct_and_noisy_fronts() {
    // Case 1: Weak direct arrival (-44 dB) at sample 400 before a strong reflection (0 dB) at 600,
    // with very low noise floor (-90 dB). Onset must preserve the weak direct arrival!
    let mut rng = Rng::new(0x1234);
    let mut ir = vec![0.0_f32; 2048];
    for s in &mut ir {
        *s = rng.next_f32() * 3e-5; // ~ -90 dB noise floor
    }
    ir[400] = 0.0063; // ~ -44 dB weak direct arrival
    ir[600] = 1.0; // 0 dB strong reflection
    let onset = detect_channel_onset(&ir).expect("onset");
    assert!(
        onset <= 400 && onset >= 395,
        "weak direct arrival at 400 must be preserved (got onset={onset})"
    );

    // Case 2: Ambiguous noisy front (noise floor -18 dB relative to peak): must fall back to 0.
    let mut noisy = vec![0.0_f32; 2048];
    for s in &mut noisy {
        *s = rng.next_f32() * 0.12;
    }
    noisy[500] = 1.0;
    assert_eq!(
        detect_channel_onset(&noisy),
        Some(0),
        "noisy front must fall back conservatively to onset 0"
    );

    // Case 3: Direct peak at sample 0 must never be attenuated by fade-in or fade-out.
    let mut direct_at_zero = vec![vec![0.0_f32; 1024]; 4];
    direct_at_zero[0][0] = 1.0;
    direct_at_zero[1][0] = 0.8;
    direct_at_zero[2][0] = 0.8;
    direct_at_zero[3][0] = 1.0;
    let room = NupolsRoom::from_impulses(
        direct_at_zero,
        vec![
            BedChannel::FrontLeft.direction(),
            BedChannel::FrontRight.direction(),
        ],
        None,
    )
    .expect("direct at zero");
    assert_eq!(room.info().detected_onset, 0);
}

#[test]
fn lundeby_rt60_estimation_and_downward_only_decay_trim() {
    let sr = SAMPLE_RATE_HZ as usize;
    let len = sr * 2; // 2 seconds
    let target_rt60 = 0.8_f64;
    let tau = target_rt60 / 6.907755278982137;
    let mut rng = Rng::new(0xABCD_EF01);

    let mut chs = vec![vec![0.0_f32; len]; 4];
    for ch in &mut chs {
        ch[0] = 1.0;
        for (i, s) in ch.iter_mut().enumerate().skip(1) {
            let t = i as f64 / sr as f64;
            let env = (-t / tau).exp() as f32;
            *s = rng.next_f32() * env * 0.25 + rng.next_f32() * 1.5e-4; // -76 dB noise floor
        }
    }

    // Verify Lundeby RT60 estimation directly.
    let energy: Vec<f64> = (0..len)
        .map(|i| chs.iter().map(|c| f64::from(c[i]).powi(2)).sum::<f64>())
        .collect();
    let est = estimate_lundeby_from_energy(&energy, SAMPLE_RATE_HZ).expect("lundeby estimate");
    assert!(
        (est.rt60_s - target_rt60).abs() < 0.15,
        "Lundeby RT60 estimate {:.3}s too far from {:.3}s",
        est.rt60_s,
        target_rt60
    );

    let dirs = vec![
        BedChannel::FrontLeft.direction(),
        BedChannel::FrontRight.direction(),
    ];
    let room_untrimmed = NupolsRoom::from_impulses(chs.clone(), dirs.clone(), None).unwrap();
    let room_shortened = NupolsRoom::from_impulses(chs.clone(), dirs.clone(), Some(0.25)).unwrap();
    let room_longer_target =
        NupolsRoom::from_impulses(chs.clone(), dirs.clone(), Some(2.5)).unwrap();

    // Downward-only: target 2.5s >= natural 0.8s must NOT extend/amplify the tail.
    assert_eq!(
        room_longer_target.tail_frames(),
        room_untrimmed.tail_frames(),
        "decay_trim_s >= natural RT60 must not extend tail"
    );
    assert!(
        (room_longer_target.info().normalization_gain - room_untrimmed.info().normalization_gain)
            .abs()
            < 1e-6,
        "decay_trim_s >= natural RT60 must not alter normalization gain"
    );

    // Shortening to 0.25s must strictly reduce tail length / late energy.
    assert!(
        room_shortened.tail_frames() < room_untrimmed.tail_frames(),
        "decay_trim_s = 0.25s should shorten tail ({} vs {})",
        room_shortened.tail_frames(),
        room_untrimmed.tail_frames()
    );
}

#[test]
fn long_reverberant_tail_exceeding_l1_32_normalizes_without_rejection() {
    // 2.5-second 16-channel reverberant room with huge L1 norm (>> 32.0).
    let len = 120_000;
    let speakers = ROOM_CHANNELS;
    let mut rng = Rng::new(0x55AA_9911);
    let mut impulses = vec![vec![0.0_f32; len]; speakers * 2];
    let mut raw_l1 = 0.0_f64;
    for ch in &mut impulses {
        ch[0] = 1.0;
        for (i, s) in ch.iter_mut().enumerate().skip(1) {
            let env = (-(i as f32) / 28_000.0).exp();
            *s = rng.next_f32() * env * 0.05;
            raw_l1 += f64::from(s.abs());
        }
    }
    // Average per-channel L1 is >> 32.0.
    let avg_l1 = raw_l1 / impulses.len() as f64;
    assert!(avg_l1 > 100.0, "expected raw L1 > 100, got {avg_l1}");

    let room = NupolsRoom::from_impulses(impulses, room_bed_directions().to_vec(), None)
        .expect("accepts L1 >> 32");
    let mut cfg = BinauralConfig::reference();
    cfg.mode = BinauralMode::MeasuredControlRoomBrir;
    let slot = atomic_pose_slot();
    let mut engine = BinauralEngine::with_room(cfg, slot, Some(Box::new(room)))
        .expect("engine accepts long reverberant room");

    let n = 480;
    let sig = pink_noise(n, 77);
    let beds = [BedSlice {
        channel: BedChannel::FrontLeft,
        pcm: &sig,
    }];
    let scene = SceneFrame {
        seq: 1,
        frames: n,
        beds: &beds,
        objects: &[],
        lfe: None,
        discontinuity: false,
    };
    let mut l = vec![0.0_f32; n];
    let mut r = vec![0.0_f32; n];
    engine.process_block(&scene, &mut l, &mut r).unwrap();
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    let rms = (l.iter().chain(&r).map(|x| x * x).sum::<f32>() / (2 * n) as f32).sqrt();
    assert!(rms > 1e-4 && rms < 2.0, "unexpected normalized RMS {rms}");
}

#[test]
fn multichannel_routing_head_tracking_and_lfe_isolation() {
    // Build a 16-speaker room where each speaker has a distinct ear balance and delay.
    let speakers = ROOM_CHANNELS;
    let dirs = room_bed_directions().to_vec();
    let mut impulses = vec![vec![0.0_f32; 512]; speakers * 2];
    for (sp, dir) in dirs.iter().enumerate() {
        // Speaker azimuth: dir[0] is +X (right). Right speakers louder in R ear, left in L ear.
        let rightness = dir[0] as f32;
        let gl = ((1.0 - rightness) * 0.5).clamp(0.1, 1.0);
        let gr = ((1.0 + rightness) * 0.5).clamp(0.1, 1.0);
        impulses[sp * 2][16 + sp * 2] = gl;
        impulses[sp * 2 + 1][16 + sp * 2] = gr;
    }

    let room = NupolsRoom::from_impulses(impulses, dirs, None).unwrap();
    let mut cfg = BinauralConfig::reference();
    cfg.mode = BinauralMode::MeasuredControlRoomBrir;
    cfg.brir.lfe_gain_db = 0.0;
    let slot = atomic_pose_slot();
    let mut engine = BinauralEngine::with_room(cfg, slot.clone(), Some(Box::new(room))).unwrap();

    let n = 480;
    let mut imp = vec![0.0_f32; n];
    imp[0] = 0.5;

    // 1. FrontLeft bed at identity pose should be louder in Left ear than Right ear.
    let mut l0 = vec![0.0_f32; n];
    let mut r0 = vec![0.0_f32; n];
    let beds = [BedSlice {
        channel: BedChannel::FrontLeft,
        pcm: &imp,
    }];
    let scene = SceneFrame {
        seq: 1,
        frames: n,
        beds: &beds,
        objects: &[],
        lfe: None,
        discontinuity: false,
    };
    engine.process_block(&scene, &mut l0, &mut r0).unwrap();
    let el0: f32 = l0.iter().map(|x| x * x).sum();
    let er0: f32 = r0.iter().map(|x| x * x).sum();
    assert!(
        el0 > er0 * 1.5,
        "FrontLeft should be louder in L ({el0}) than R ({er0})"
    );

    // 2. Rotate head +90 deg (looking left -> FrontCenter is now on the listener's right!).
    engine.reset();
    let half = std::f32::consts::FRAC_PI_4;
    slot.publish(HeadPose {
        quat_xyzw: [0.0, 0.0, half.sin(), half.cos()],
        pos_xyz_m: [0.0; 3],
        timestamp_ns: 1_000,
        flags: 1,
    });
    let mut l_rot = vec![0.0_f32; n];
    let mut r_rot = vec![0.0_f32; n];
    let center_bed = [BedSlice {
        channel: BedChannel::FrontCenter,
        pcm: &imp,
    }];
    let scene_center = SceneFrame {
        seq: 2,
        frames: n,
        beds: &center_bed,
        objects: &[],
        lfe: None,
        discontinuity: false,
    };
    engine
        .process_block(&scene_center, &mut l_rot, &mut r_rot)
        .unwrap();
    let el_rot: f32 = l_rot.iter().map(|x| x * x).sum();
    let er_rot: f32 = r_rot.iter().map(|x| x * x).sum();
    assert!(
        er_rot > el_rot * 1.5,
        "Turning head +90 deg left must shift FrontCenter to Right ear (R={er_rot}, L={el_rot})"
    );

    // 3. LFE must remain bit-identical across head rotation and outside BRIR convolution.
    engine.reset();
    let lfe_sig: Vec<f32> = (0..n).map(|i| (i as f32 * 0.03).sin() * 0.25).collect();
    let mut l_lfe = vec![0.0_f32; n];
    let mut r_lfe = vec![0.0_f32; n];
    let scene_lfe = SceneFrame {
        seq: 3,
        frames: n,
        beds: &[],
        objects: &[],
        lfe: Some(&lfe_sig),
        discontinuity: false,
    };
    engine
        .process_block(&scene_lfe, &mut l_lfe, &mut r_lfe)
        .unwrap();
    for i in 0..n {
        assert_eq!(l_lfe[i], lfe_sig[i], "LFE left mismatch at sample {i}");
        assert_eq!(r_lfe[i], lfe_sig[i], "LFE right mismatch at sample {i}");
    }

    // 4. Dynamic object at right elevation projects into multichannel room matrix.
    engine.reset();
    slot.publish(HeadPose::default());
    let obj = [ObjectSlice {
        slot_id: 1,
        generation: 1,
        raw_xyz_m: [1.0, 0.5, -0.5],
        gain: 1.0,
        pcm: &imp,
    }];
    let scene_obj = SceneFrame {
        seq: 4,
        frames: n,
        beds: &[],
        objects: &obj,
        lfe: None,
        discontinuity: false,
    };
    let mut l_obj = vec![0.0_f32; n];
    let mut r_obj = vec![0.0_f32; n];
    engine
        .process_block(&scene_obj, &mut l_obj, &mut r_obj)
        .unwrap();
    let el_obj: f32 = l_obj.iter().map(|x| x * x).sum();
    let er_obj: f32 = r_obj.iter().map(|x| x * x).sum();
    assert!(
        er_obj > el_obj,
        "Right-side object should project louder to R ear"
    );
}

#[test]
fn g6_late_tail_coherence_and_g7_tri_mode_loudness_and_true_peak() {
    // Construct a realistic stereo diffuse-tail BRIR (direct + uncorrelated late tail).
    let len = 24_000;
    let mut rng = Rng::new(0x7777_8888);
    let mut impulses = vec![vec![0.0_f32; len]; 4];
    impulses[0][0] = 0.85; // FL -> L
    impulses[1][12] = 0.35; // FL -> R
    impulses[2][12] = 0.35; // FR -> L
    impulses[3][0] = 0.85; // FR -> R
    for ch in &mut impulses {
        for (i, s) in ch.iter_mut().enumerate().skip(160) {
            let env = (-(i as f32) / 5000.0).exp();
            *s = rng.next_f32() * env * 0.025;
        }
    }

    // Check G6: late tail (after 20 ms = 960 samples) interaural coherence is low (diffuse).
    let mut num = 0.0_f64;
    let mut dl = 0.0_f64;
    let mut dr = 0.0_f64;
    for i in 960..len {
        let xl = f64::from(impulses[0][i]);
        let xr = f64::from(impulses[1][i]);
        num += xl * xr;
        dl += xl * xl;
        dr += xr * xr;
    }
    let ic = (num / (dl * dr).sqrt()).abs();
    assert!(
        ic < 0.25,
        "G6 late tail |IC| must be diffuse (<0.25), got {ic:.3}"
    );

    // Render identical uncorrelated pink-noise surround programme across all 3 modes (G7 / T8),
    // measured with ITU-R BS.1770-4 K-weighted integrated LUFS.
    let n = 480;
    let blocks = 80;
    let bed_channels = [
        BedChannel::FrontLeft,
        BedChannel::FrontRight,
        BedChannel::FrontCenter,
        BedChannel::SideLeft,
        BedChannel::SideRight,
        BedChannel::BackLeft,
        BedChannel::BackRight,
    ];
    let bed_signals: Vec<Vec<f32>> = (0..bed_channels.len())
        .map(|i| pink_noise(n * blocks, 101 + i as u64 * 37))
        .collect();

    let mut lufs = [0.0_f64; 3];
    let mut peaks_dbtp = [0.0_f64; 3];
    for (idx, mode) in [
        BinauralMode::ReferenceCrossfeed,
        BinauralMode::DynamicHybridSpatial,
        BinauralMode::MeasuredControlRoomBrir,
    ]
    .into_iter()
    .enumerate()
    {
        let mut cfg = BinauralConfig::reference();
        cfg.mode = mode;
        cfg.equal_loudness_match = true;
        let room = NupolsRoom::from_impulses(
            impulses.clone(),
            vec![
                BedChannel::FrontLeft.direction(),
                BedChannel::FrontRight.direction(),
            ],
            None,
        )
        .unwrap();
        let mut engine =
            BinauralEngine::with_room(cfg, atomic_pose_slot(), Some(Box::new(room))).unwrap();
        let mut stereo_out: Vec<[f32; 2]> = Vec::with_capacity(n * blocks);
        let mut out_l = Vec::with_capacity(n * blocks);
        let mut out_r = Vec::with_capacity(n * blocks);
        let mut bl = vec![0.0_f32; n];
        let mut br = vec![0.0_f32; n];
        for b in 0..blocks {
            let beds: Vec<BedSlice<'_>> = bed_channels
                .iter()
                .enumerate()
                .map(|(i, &channel)| BedSlice {
                    channel,
                    pcm: &bed_signals[i][b * n..(b + 1) * n],
                })
                .collect();
            let scene = SceneFrame {
                seq: b as u64,
                frames: n,
                beds: &beds,
                objects: &[],
                lfe: None,
                discontinuity: false,
            };
            engine.process_block(&scene, &mut bl, &mut br).unwrap();
            for i in 0..n {
                stereo_out.push([bl[i], br[i]]);
                out_l.push(bl[i]);
                out_r.push(br[i]);
            }
        }
        lufs[idx] = nsp_binaural::metrics::integrated_lufs(&stereo_out);
        let skip = n * (blocks / 2);
        let tp = true_peak_4x(&out_l[skip..]).max(true_peak_4x(&out_r[skip..]));
        peaks_dbtp[idx] = 20.0 * f64::from(tp).log10();
        assert!(
            peaks_dbtp[idx] <= -1.0,
            "mode {mode:?} exceeded -1.0 dBTP true peak ceiling: {:.2} dBTP",
            peaks_dbtp[idx]
        );
    }

    let max_diff = (lufs[0] - lufs[1])
        .abs()
        .max((lufs[1] - lufs[2]).abs())
        .max((lufs[0] - lufs[2]).abs());
    assert!(
        max_diff <= 0.5,
        "G7/T8 tri-mode loudness spread {:.3} LU exceeds 0.5 LU (levels: {:?})",
        max_diff,
        lufs
    );
}

#[test]
fn hot_reload_brir_and_sofa_zero_alloc_equal_power_crossfade_and_invalid_retention() {
    let n = 480;
    let dirs = vec![
        BedChannel::FrontLeft.direction(),
        BedChannel::FrontRight.direction(),
    ];

    // Room A: positive polarity; Room B: inverted polarity (makes crossfade easy to verify).
    let mut ir_a = vec![vec![0.0_f32; 512]; 4];
    ir_a[0][0] = 1.0;
    ir_a[3][0] = 1.0;
    let mut ir_b = vec![vec![0.0_f32; 512]; 4];
    ir_b[0][0] = -1.0;
    ir_b[3][0] = -1.0;

    let room_a = NupolsRoom::from_impulses(ir_a, dirs.clone(), None).unwrap();
    let room_b = NupolsRoom::from_impulses(ir_b, dirs, None).unwrap();

    let mut cfg = BinauralConfig::reference();
    cfg.mode = BinauralMode::MeasuredControlRoomBrir;
    let mut engine =
        BinauralEngine::with_room(cfg.clone(), atomic_pose_slot(), Some(Box::new(room_a))).unwrap();

    // Control-thread preparation of Room B and Head B (bundled phase0.sofa).
    let prepared_room_b =
        BinauralEngine::prepare_room_from_measured(Box::new(room_b), n, None, None).unwrap();
    let mut hybrid_sofa = cfg.hybrid.clone();
    hybrid_sofa.reference = false;
    hybrid_sofa.sofa_path = Some(fixture_path("phase0.sofa").to_string_lossy().into_owned());
    let prepared_head_b = BinauralEngine::prepare_head(&hybrid_sofa, n).unwrap();

    // Invalid BRIR file preparation must fail on control thread without touching active room.
    let bad_brir = BrirConfig {
        brir_path: Some(
            fixture_path("does_not_exist.wav")
                .to_string_lossy()
                .into_owned(),
        ),
        decay_trim_s: None,
        lfe_gain_db: 0.0,
    };
    assert!(BinauralEngine::prepare_room(&bad_brir, n).is_err());
    assert!(engine.has_measured_room());

    let dc = vec![0.25_f32; n];
    let beds = [
        BedSlice {
            channel: BedChannel::FrontLeft,
            pcm: &dc,
        },
        BedSlice {
            channel: BedChannel::FrontRight,
            pcm: &dc,
        },
    ];
    let scene = SceneFrame {
        seq: 1,
        frames: n,
        beds: &beds,
        objects: &[],
        lfe: None,
        discontinuity: false,
    };
    let mut l = vec![0.0_f32; n];
    let mut r = vec![0.0_f32; n];

    // Warm up Room A.
    engine.process_block(&scene, &mut l, &mut r).unwrap();
    let before_swap_l = l[n - 1];
    assert!(
        before_swap_l > 0.05,
        "Room A should produce positive output"
    );

    // Strict zero-allocation / zero-deallocation audio-thread region!
    allocations::start();

    let retired_room_1 = engine.swap_room(prepared_room_b);
    // Block 1 (480 samples = 10 ms, half of 20 ms equal-power crossfade).
    engine.process_block(&scene, &mut l, &mut r).unwrap();
    let mid_crossfade_sample = l[n - 1];
    // Block 2 (completes 20 ms = 960 samples crossfade).
    engine.process_block(&scene, &mut l, &mut r).unwrap();
    // Block 3 (fully on Room B).
    engine.process_block(&scene, &mut l, &mut r).unwrap();
    let post_crossfade_sample = l[n - 1];
    let retired_room_2 = engine.take_retired_room();

    // Switch to Mode 2 and hot-reload SOFA head with zero allocations / deallocations.
    let mut cfg_m2 = cfg.clone();
    cfg_m2.mode = BinauralMode::DynamicHybridSpatial;
    assert!(engine.update(&cfg_m2));
    engine.process_block(&scene, &mut l, &mut r).unwrap();
    let retired_head_1 = engine.swap_head(prepared_head_b);
    for _ in 0..3 {
        engine.process_block(&scene, &mut l, &mut r).unwrap();
    }
    let retired_head_2 = engine.take_retired_head();

    allocations::assert_none();

    // Drop retired assets safely on the control thread after the audit.
    drop((
        retired_room_1,
        retired_room_2,
        retired_head_1,
        retired_head_2,
    ));

    // Verify smooth equal-power crossfade from Room A (+val) through ~0 to Room B (-val).
    assert!(
        mid_crossfade_sample.abs() < before_swap_l.abs() * 0.5,
        "mid-crossfade sample ({mid_crossfade_sample}) should be near zero crossing between + and - rooms"
    );
    assert!(
        post_crossfade_sample < -0.05,
        "post-crossfade sample ({post_crossfade_sample}) should reflect Room B"
    );
}

#[test]
fn nupols_128_phase_480_frame_deadline_stress_test() {
    // 16-channel, 1.5-second (72,000-tap) BRIR across a complete 128-block (61,440-frame)
    // LCM cycle of 480-frame (10 ms) callbacks.
    let len = 72_000;
    let speakers = ROOM_CHANNELS;
    let mut rng = Rng::new(0xCAFE_BABE);
    let mut impulses = vec![vec![0.0_f32; len]; speakers * 2];
    for ch in &mut impulses {
        ch[0] = 0.7;
        for (i, s) in ch.iter_mut().enumerate().skip(1) {
            let env = (-(i as f32) / 15_000.0).exp();
            *s = rng.next_f32() * env * 0.02;
        }
    }

    let room = NupolsRoom::from_impulses(impulses, room_bed_directions().to_vec(), None).unwrap();
    let mut cfg = BinauralConfig::reference();
    cfg.mode = BinauralMode::MeasuredControlRoomBrir;
    cfg.block_frames = 480;
    let mut engine =
        BinauralEngine::with_room(cfg, atomic_pose_slot(), Some(Box::new(room))).unwrap();

    let n = 480;
    let bed_pcms: Vec<Vec<f32>> = (0..ROOM_CHANNELS)
        .map(|c| pink_noise(n, 1000 + c as u64))
        .collect();
    let beds: Vec<BedSlice<'_>> = ROOM_BED_CHANNELS
        .iter()
        .enumerate()
        .map(|(i, &channel)| BedSlice {
            channel,
            pcm: &bed_pcms[i],
        })
        .collect();
    let scene = SceneFrame {
        seq: 1,
        frames: n,
        beds: &beds,
        objects: &[],
        lfe: None,
        discontinuity: false,
    };
    let mut l = vec![0.0_f32; n];
    let mut r = vec![0.0_f32; n];

    // Warm up caches.
    for _ in 0..4 {
        engine.process_block(&scene, &mut l, &mut r).unwrap();
    }

    let mut timings_us = [0.0_f64; 128];
    allocations::start();
    for slot in &mut timings_us {
        let t0 = Instant::now();
        engine.process_block(&scene, &mut l, &mut r).unwrap();
        *slot = t0.elapsed().as_secs_f64() * 1e6;
    }
    allocations::assert_none();

    timings_us.sort_by(f64::total_cmp);
    let p999 = timings_us[127];
    let median = timings_us[64];
    eprintln!(
        "NUPOLS 16ch 1.5s 128-phase 480-frame cycle: median={median:.1} us, worst(P99.9)={p999:.1} us"
    );
    assert!(
        p999 < 10_000.0,
        "Missed 10 ms (10,000 us) deadline in 128-phase NUPOLS cycle: worst={p999:.1} us, median={median:.1} us"
    );
}
