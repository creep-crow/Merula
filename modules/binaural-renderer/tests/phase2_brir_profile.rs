use nsp_binaural::{
    BinauralError,
    brir_profile::{BrirCompensation, BrirEmitter, PreparedBrir, is_multichannel_wav},
};

fn synthetic(left: Vec<f32>, right: Vec<f32>) -> BrirEmitter {
    BrirEmitter {
        direction: [0., 0., -1.],
        ir: [left, right],
        measurement: 0,
        emitter: 0,
    }
}

fn wav(channels: usize, frames: usize, rate: u32, float: bool) -> Vec<u8> {
    let bytes_per_frame = channels * 4;
    let data_size = frames * bytes_per_frame;
    let fmt_size = 16_u32;
    let riff_size = 4 + 8 + fmt_size as usize + 8 + data_size;
    let mut out = Vec::with_capacity(8 + riff_size);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(riff_size as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&fmt_size.to_le_bytes());
    out.extend_from_slice(&(if float { 3_u16 } else { 1 }).to_le_bytes());
    out.extend_from_slice(&(channels as u16).to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * bytes_per_frame as u32).to_le_bytes());
    out.extend_from_slice(&(bytes_per_frame as u16).to_le_bytes());
    out.extend_from_slice(&32_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_size as u32).to_le_bytes());
    for frame in 0..frames {
        for channel in 0..channels {
            let value: f32 = if channels == 16 && (channel == 6 || channel == 7) {
                0.
            } else if frame == 10 + channel {
                0.25
            } else {
                0.
            };
            if float {
                out.extend_from_slice(&value.to_le_bytes());
            } else {
                out.extend_from_slice(&((value * 2_147_483_648.) as i32).to_le_bytes());
            }
        }
    }
    out
}

#[test]
fn impulcifer_tracks_are_pairwise_directional_and_lfe_is_ignored() {
    let mut bytes = wav(16, 1024, 48_000, true);
    // Output LFE is independent. Its impulse does not affect this matrix.
    bytes[44 + 6 * 4..44 + 7 * 4].copy_from_slice(&42_f32.to_le_bytes());
    assert!(is_multichannel_wav(&bytes));
    let p = PreparedBrir::from_bytes(bytes, None).unwrap();
    assert_eq!(p.compensation, BrirCompensation::Unknown);
    assert!(p.wav_layout);
    assert_eq!(p.emitters.len(), 7);
    for (emitter, track) in p.emitters.iter().zip([0, 2, 4, 8, 10, 12, 14]) {
        assert_eq!(peak(&emitter.ir[0]), track + 10);
        assert_eq!(peak(&emitter.ir[1]), track + 11);
        assert_eq!(emitter.ir[0][track + 10], p.gain * 0.25);
    }
    assert_eq!(p.onset, 10);
    assert!((p.gain - 10_f32.powf(6. / 20.)).abs() < 1e-6);
}

#[test]
fn weak_early_arrival_is_retained_before_the_stronger_reflection() {
    for noise in [0., 1e-6] {
        let mut left = vec![noise; 4096];
        let mut right = left.clone();
        left[325] = 0.0001;
        right[338] = -0.00005;
        left[880] = 1.;
        right[896] = 0.75;
        let p = PreparedBrir::from_emitters(vec![synthetic(left, right)], None).unwrap();
        assert_eq!(p.onset, 48);
        assert_eq!(p.removed_frames, 325 - 48);
        assert_eq!(p.emitters[0].ir[0][48], p.gain * 0.0001);
        assert_eq!(p.emitters[0].ir[1][61], p.gain * (-0.00005));
        assert_eq!(peak(&p.emitters[0].ir[0]), 48 + 880 - 325);
        assert_eq!(peak(&p.emitters[0].ir[1]), 48 + 896 - 325);
        assert_eq!(p.emitters[0].ir[0][0], 0.);
        assert!(p.decay[0].is_none());

        // No leading silence. A weak wavefront occupies the entire first
        // analysis window and cannot safely be treated as the noise floor.
        for length in [60, 700] {
            let mut direct = vec![noise; 4096];
            direct[..length].fill(0.0001);
            direct[700] = 1.;
            let q =
                PreparedBrir::from_emitters(vec![synthetic(direct.clone(), direct)], None).unwrap();
            assert_eq!(q.removed_frames, 0);
            assert_eq!(q.onset, 0);
            assert_eq!(q.emitters[0].ir[0][0], q.gain * 0.0001);
        }
    }
}

#[test]
fn subthreshold_wavefront_keeps_all_samples_and_binaural_timing() {
    let noise: Vec<_> = (0..4096)
        .map(|i| if i % 2 == 0 { 1e-5 } else { -1e-5 })
        .collect();
    let mut reflection = noise.clone();
    reflection[880] = 1.;
    // Independent blank control. A weak precursor changes the trigger time,
    // whereas an ordinary stationary floor does not prevent head trimming.
    let control = PreparedBrir::from_emitters(
        vec![synthetic(reflection.clone(), reflection.clone())],
        None,
    )
    .unwrap();
    assert_eq!(control.removed_frames, 880 - 48);
    for offset in [0, 13] {
        let mut left = reflection.clone();
        let mut right = reflection.clone();
        left[325..333].fill(7e-5);
        right[325 + offset..333 + offset].fill(-7e-5);
        let p = PreparedBrir::from_emitters(vec![synthetic(left, right)], None).unwrap();
        assert_eq!(p.removed_frames, 325 - 48);
        assert_eq!(p.onset, 48);
        for (ear, (delay, amplitude)) in p.emitters[0].ir.iter().zip([(0, 7e-5), (offset, -7e-5)]) {
            assert_eq!(&ear[48 + delay..56 + delay], &[p.gain * amplitude; 8]);
            assert_eq!(peak(ear) - (48 + delay), 880 - 325 - delay);
        }
    }
}

#[test]
fn negative_and_nonfinite_decay_are_rejected() {
    for trim in [
        -1.,
        -f32::from_bits(1),
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        assert!(matches!(
            PreparedBrir::from_bytes(wav(16, 64, 48_000, true), Some(trim)),
            Err(BinauralError::BrirLoadFailed(_))
        ));
    }
    assert!(PreparedBrir::from_bytes(wav(16, 1024, 44_100, false), None).is_ok());
}

#[test]
fn multi_channel_wav_preserves_track_indices_and_direction_angles() {
    let prepared = PreparedBrir::from_bytes(wav(16, 1024, 48_000, true), None).unwrap();
    let expected_angles = [30., -30., 0., 150., -150., 90., -90.];
    for (emitter, angle) in prepared.emitters.iter().zip(expected_angles) {
        let azimuth = (-emitter.direction[0])
            .atan2(-emitter.direction[2])
            .to_degrees();
        assert!((azimuth - angle).abs() < 1e-9);
    }
    assert!(prepared.emitters.iter().all(|emitter| {
        emitter
            .ir
            .iter()
            .all(|ir| ir.iter().any(|x| *x != 0.) && ir.iter().all(|x| x.is_finite()))
    }));
}

#[test]
fn wav_rate_conversion_and_pcm32_are_supported() {
    // HeSuVi places the front centre in tracks 6 and 13 (zero-based).
    // Right-side speakers have the right ear first.
    for rate in [8000_u32, 44_100, 48_000, 96_000, 192_000] {
        let bytes = wav(14, 480, rate, false);
        let p = PreparedBrir::from_bytes(bytes, None).unwrap();
        assert_eq!(p.emitters.len(), 7);
        let tracks = [[0, 1], [8, 7], [6, 13], [4, 5], [12, 11], [2, 3], [10, 9]];
        for (emitter, channel_pair) in p.emitters.iter().zip(tracks) {
            for (ir, ch) in emitter.ir.iter().zip(channel_pair) {
                let expected = (ch + 10) as f64 * 48_000. / f64::from(rate);
                let got = (peak(ir) + p.removed_frames) as f64;
                assert!(
                    (got - expected).abs() <= 0.51,
                    "rate {rate}, track {ch}, got {got} expected {expected}"
                );
                assert_eq!(
                    ir.len() + p.removed_frames,
                    (480_usize * 48_000).div_ceil(rate as usize)
                );
            }
        }
    }
}

#[test]
fn extension_and_content_must_agree() {
    let bytes = wav(16, 32, 48_000, true);
    let root = env!("CARGO_MANIFEST_DIR");
    assert!(
        PreparedBrir::from_file_bytes(&format!("{root}/room.wav"), bytes.clone(), None).is_ok()
    );
    assert!(PreparedBrir::from_file_bytes(&format!("{root}/room.sofa"), bytes, None).is_err());
    let sofa = include_bytes!("data/MRNE-MRE.sofa").to_vec();
    assert!(PreparedBrir::from_file_bytes(&format!("{root}/room.wav"), sofa, None).is_err());
    assert!(PreparedBrir::load(&format!("{root}/tests/data/phase0.sofa"), None).is_err());
    let prepared = PreparedBrir::load(&format!("{root}/tests/data/MRNE-MRE.sofa"), None).unwrap();
    // All Data.Delay values are positive. The first source pulse is at
    // sample zero with 0.25 extra samples, after the common FIR guard.
    assert_eq!(prepared.onset as f64, prepared.origin_shift_samples);
    assert_eq!(prepared.removed_frames, 0);
}

fn peak(h: &[f32]) -> usize {
    h.iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .unwrap()
        .0
}

fn centroid(h: &[f32]) -> f64 {
    let (weight, sum) = h.iter().enumerate().fold((0., 0.), |(w, s), (i, &x)| {
        (w + i as f64 * f64::from(x), s + f64::from(x))
    });
    weight / sum
}

#[test]
fn unknown_wav_layout_duplicate_partial_and_nonfinite_chunks_are_rejected() {
    for count in [1, 2, 4, 7, 8, 12, 15, 18] {
        let invalid = wav(count, 256, 48_000, true);
        assert!(!is_multichannel_wav(&invalid));
        assert!(PreparedBrir::from_bytes(invalid, None).is_err());
    }
    let bytes = wav(16, 128, 48_000, true);
    let size = bytes.len();
    for len in [0, 4, 12, 18, 20, 25, 42, size - 1] {
        assert!(PreparedBrir::from_bytes(bytes[..len].to_vec(), None).is_err());
    }
    for offset in [4, 8, 16, 20, 22, 26, 30, 32, 34, 40] {
        let mut bad = bytes.clone();
        bad[offset] ^= 0x80;
        assert!(
            PreparedBrir::from_bytes(bad, None).is_err(),
            "offset {offset}"
        );
    }
    for chunk in [&bytes[12..36], &bytes[36..], b"JUNK\x01\0\0\0x"] {
        let mut bad = bytes.clone();
        bad.extend_from_slice(chunk);
        bad[4..8].copy_from_slice(&((size + chunk.len() - 8) as u32).to_le_bytes());
        assert!(PreparedBrir::from_bytes(bad, None).is_err());
    }
    for ch in [0, 6, 15] {
        let mut bad = bytes.clone();
        bad[44 + ch * 4..48 + ch * 4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(PreparedBrir::from_bytes(bad, None).is_err());
    }
    let mut empty = bytes;
    empty[44..].fill(0);
    assert!(PreparedBrir::from_bytes(empty, None).is_err());
}

#[test]
fn omitted_wav_speakers_keep_their_original_indices_and_extensible_ears() {
    let mut bytes = wav(16, 128, 48_000, true);
    for ch in [0, 1, 8, 9, 10, 11] {
        let pos = 44 + ((10 + ch) * 16 + ch) * 4;
        bytes[pos..pos + 4].fill(0);
    }
    // WAVEFORMATEXTENSIBLE with a non-speaker-specific channel mask.
    bytes[20..22].copy_from_slice(&0xfffe_u16.to_le_bytes());
    bytes[16..20].copy_from_slice(&40_u32.to_le_bytes());
    bytes.splice(
        36..36,
        [
            22, 0, 32, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113,
        ],
    );
    let size = bytes.len() - 8;
    bytes[4..8].copy_from_slice(&(size as u32).to_le_bytes());
    let prepared = PreparedBrir::from_bytes(bytes.clone(), None).unwrap();
    let kept: Vec<_> = prepared.emitters.iter().map(|x| x.emitter).collect();
    assert_eq!(kept, [1, 2, 5, 6]);
    assert_eq!(prepared.onset, 12);
    bytes[59] = 0;
    assert!(PreparedBrir::from_bytes(bytes, None).is_err());
}

#[test]
fn sofa_axes_orientation_ear_order_and_fractional_delays_survive_preparation_once() {
    let a = include_bytes!("data/MRNE-MRE-inherited.sofa");
    let b = include_bytes!("data/MREN-MRE-explicit.sofa");
    let delays = [[3., 6.75, 0., 1.125], [0.25, 0.75, 0.9375, 2.3125]];
    let strengths = [[3., 4., 1., 2.], [5., 6., 7., 8.]];
    for bytes in [&a[..], &b[..]] {
        let p = PreparedBrir::from_bytes(bytes.to_vec(), None).unwrap();
        assert!(!p.wav_layout);
        assert_eq!(p.emitters.len(), 4);
        assert_eq!(p.measurements.len(), 2);
        assert!(p.measurements[0].reversed_ears);
        assert!(!p.measurements[1].reversed_ears);
        let common = p.origin_shift_samples - 0.75 - p.removed_frames as f64;
        for (i, e) in p.emitters.iter().enumerate() {
            let m = i / 2;
            assert_eq!((e.measurement, e.emitter), (m, i % 2));
            let direction = match i {
                0 | 2 => [0., 1., 0.],
                1 => [0., 0., 1.],
                _ => [0., 0., -1.],
            };
            assert!(
                e.direction
                    .iter()
                    .zip(direction)
                    .all(|(&v, t)| (v - t).abs() < 1e-5)
            );
            for (ear, ir) in e.ir.iter().enumerate() {
                let row = ear * 2 + e.emitter;
                let expected = [480., 128.][m] + delays[m][row] + common;
                let offset = centroid(ir) - expected;
                assert!(
                    offset.abs() < 0.001,
                    "M={m}, row={row}, got {offset} samples error"
                );
                let magnitude = ir.iter().map(|&x| f64::from(x)).sum::<f64>() / f64::from(p.gain);
                assert!((magnitude - strengths[m][row]).abs() < 0.0001);
            }
        }
    }
}

#[test]
fn dense_room_exceeding_the_eq_l1_limit_uses_one_safe_gain_for_both_ears() {
    let left = vec![0.01; 72_000];
    let right = vec![-0.005; 72_000];
    let p = PreparedBrir::from_emitters(vec![synthetic(left, right)], None).unwrap();
    let [l, r] = &p.emitters[0].ir;
    assert_eq!(l.len(), 72_000);
    assert!(l.iter().map(|&x| f64::from(x).abs()).sum::<f64>() > 32.);
    assert!(l.iter().zip(r).all(|(&x, &y)| x == -2. * y));
    let power = l
        .iter()
        .chain(r)
        .map(|&x| f64::from(x).powi(2))
        .sum::<f64>();
    assert!((power - 1.).abs() < 1e-6);
}

#[test]
fn lundeby_estimates_the_noise_floor_and_never_extends_decay() {
    let left: Vec<f32> = (0..48_000)
        .map(|i| {
            let x = 10_f64.powf(-3. * i as f64 / (48_000. * 0.4));
            (x + if i % 2 == 0 { 0.0001 } else { -0.0001 }) as f32
        })
        .collect();
    let right = left.iter().map(|x| x * 0.5).collect();
    let first = synthetic(left, right);
    let prepare = |t| PreparedBrir::from_emitters(vec![first.clone()], t).unwrap();
    let full = prepare(None);
    let short = prepare(Some(0.2));
    let long = prepare(Some(0.8));
    let fit = full.decay[0].expect("a straight 400 ms decay must be measurable");
    assert!((fit.rt60_s - 0.4).abs() < 0.005, "{fit:?}");
    assert!((fit.noise_power / 1.25e-8 - 1.).abs() < 0.1, "{fit:?}");
    assert!((fit.intersection - 25_600.).abs() < 300., "{fit:?}");
    let [l, r] = &full.emitters[0].ir;
    assert_eq!(l.len(), fit.intersection.ceil() as usize);
    assert_eq!(l.last(), Some(&0.));
    assert_eq!(long.emitters[0].ir, full.emitters[0].ir);
    assert_eq!(prepare(Some(f32::MAX)).emitters[0].ir, full.emitters[0].ir);
    let [a, b] = &short.emitters[0].ir;
    assert_eq!(a[0], l[0]);
    assert_eq!(b[0], r[0]);
    assert!(a.iter().zip(l).all(|(&x, &y)| x.abs() <= y.abs()));
    assert!(a.iter().zip(b).all(|(&x, &y)| x == 2. * y));
    assert!((a[9648] / l[9648] - 10_f32.powf(-1.5)).abs() < 0.001);
    for trim in [0., -0., f32::from_bits(1)] {
        let muted = prepare(Some(trim));
        let x = &muted.emitters[0].ir[0];
        assert_eq!(x[0], l[0]);
        assert_eq!(x[48], l[48]);
        // Zero-second trim clamps at 1 sample (-60 dB/sample finite rolloff)
        // instead of an infinite-slope brickwall cutoff.
        assert!(x[49].abs() <= 2e-3 * l[49].abs());
        assert!(x[50..].iter().all(|&v| v.abs() <= 2e-6));
        assert!(x[64..].iter().all(|&v| v == 0.));
    }
}

#[test]
#[ignore = "local WDR SingleRoomMIMOSRIR via MERULA_TEST_SRIR_SOFA"]
fn measured_wdr_keeps_360_poses_and_the_ear_separation() {
    let input = std::env::var("MERULA_TEST_SRIR_SOFA").unwrap();
    let raw = nsp_binaural::sofa::RoomProfile::load(&input).unwrap();
    let prepared = PreparedBrir::from_room(&raw, None).unwrap();
    assert_eq!(prepared.measurements.len(), 360);
    assert_eq!(prepared.emitters.len(), 360);
    assert_eq!(prepared.removed_frames, 0);
    let mut worst = 0.;
    for (m, e) in prepared.emitters.iter().enumerate() {
        assert_eq!((e.measurement, e.emitter), (m, 0));
        for ear in 0..2 {
            let original = raw.response(m, ear, 0).unwrap().samples;
            let i = peak(original);
            let ir = &e.ir[ear];
            assert_eq!(peak(ir) + prepared.removed_frames, i);
            assert_eq!(ir[peak(ir)], original[i] * prepared.gain);
            // Peak position alone would miss a truncated weak wavefront.
            // Verify the first 10 ms against this ear's unprocessed samples.
            assert!(
                ir[..480]
                    .iter()
                    .zip(&original[..480])
                    .all(|(&x, &y)| x == y * prepared.gain),
                "WDR changed an early sample at M={m} ear={ear}"
            );
        }
        let [front, left, _] = raw.emitter_relative_m(m, 0).unwrap();
        let expected = f64::from(left).atan2(f64::from(front));
        let error = (nsp_binaural::spherical(e.direction)[0] - expected).abs();
        worst = f64::max(worst, error);
    }
    let fitted = prepared.decay.iter().filter(|x| x.is_some()).count();
    println!(
        "WDR poses=360 peak-aligned ears=720 worst direction error={worst:.7} rad, gain={}, onset={}, removed={}, fitted={fitted}",
        prepared.gain, prepared.onset, prepared.removed_frames
    );
    assert!(worst < 1e-6);
}
