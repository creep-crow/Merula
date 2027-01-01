use super::*;
use std::f32::consts::FRAC_PI_2;

#[test]
fn symmetric_profile_stays_continuous_across_neighbour_ties() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/phase0.sofa");
    let profile = Profile::load(path).unwrap();
    for elevation in [-45_f32, 45.] {
        for azimuth in [-0.001_f32, 0., 0.001] {
            let mut l = [0.; TAPS];
            let mut r = [0.; TAPS];
            let seconds = profile.lookup_dtf_min_phase(
                azimuth.to_radians(),
                elevation.to_radians(),
                0.0875,
                &mut l,
                &mut r,
            );
            let ild = 20. * (l.iter().sum::<f32>() / r.iter().sum::<f32>()).log10();
            assert!(
                seconds.abs() < 1e-6 && ild.abs() < 0.01,
                "ITD {seconds} s, ILD {ild} dB at {azimuth}°, {elevation}°"
            );
        }
    }
}

#[test]
fn real_sofa_file_preserves_ear_order_and_fractional_delay_and_removes_common_colour() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/phase0.sofa");
    let profile = Profile::load(path).unwrap();
    assert_eq!(profile.sample_rate(), 48000);
    for (az, delay, left, right) in [
        (0., 0., 0.5, 0.5),
        (FRAC_PI_2, 15.5, 0.7, 0.1),
        (-FRAC_PI_2, -15.5, 0.1, 0.7),
    ] {
        let mut l = [0.; TAPS];
        let mut r = [0.; TAPS];
        let itd = profile.lookup_dtf_min_phase(az, 0., 0.0875, &mut l, &mut r);
        assert!((itd * 48000. - delay).abs() < 1e-4);
        // The fixture's two-tap colour is identical for all measurements.
        // Its total power is also constant, so the equalized filters are impulses.
        for (ear, gain) in [(l, left), (r, right)] {
            assert!((ear[0] - gain * 2.0_f32.sqrt()).abs() < 1e-5);
            assert!(ear[1..].iter().all(|v| v.abs() < 1e-5));
        }
    }
}

const CARDINAL: &[u8] = include_bytes!("../../tests/data/phase0.sofa");
const MULTIRATE: &[u8] = include_bytes!("../../tests/data/MRN-IR.sofa");
const MIMO: &[u8] = include_bytes!("../../tests/data/MRNE-MRE.sofa");

fn changed(values: &[f64], position: usize, value: f64) -> Vec<u8> {
    let mut replacement = values.to_vec();
    replacement[position] = value;
    replace_numbers(CARDINAL, values, &replacement)
}

fn replace_numbers(bytes: &[u8], values: &[f64], replacement: &[f64]) -> Vec<u8> {
    // These synthetic fixtures store the modified numeric fields uncompressed.
    assert_eq!(values.len(), replacement.len());
    let pattern: Vec<_> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut bytes = bytes.to_vec();
    let mut offsets = bytes
        .windows(pattern.len())
        .enumerate()
        .filter_map(|(i, v)| (v == pattern).then_some(i));
    let offset = offsets.next().unwrap();
    assert!(offsets.next().is_none());
    for (chunk, value) in bytes[offset..].chunks_exact_mut(8).zip(replacement) {
        chunk.copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn refused(bytes: Vec<u8>, field: &str) {
    match Profile::from_bytes(bytes) {
        Err(BinauralError::SofaLoadFailed(reason)) => {
            assert!(
                !reason.is_empty() && reason.contains(field),
                "expected {field}, got {reason}"
            );
        }
        _ => panic!("Expected rejection of {field}"),
    }
}

#[test]
fn malformed_files_and_wrong_sample_rate_fail_closed() {
    for len in [0, 7, 32, CARDINAL.len() / 2] {
        refused(CARDINAL[..len].to_vec(), "");
    }
    for rate in [0., 7999., 44100.5, 192001., f64::NAN, f64::INFINITY] {
        refused(changed(&[48000.], 0, rate), "Data.SamplingRate");
    }
    refused(
        changed(&[0., 0., 0., 1.5, 0., 0., 1.5, 0.], 3, f64::NAN),
        "Data.Delay",
    );
    refused(
        changed(&[0., 0.0875, 0., 0., -0.0875, 0.], 1, -0.08),
        "ReceiverPosition",
    );
    let degenerate = replace_numbers(CARDINAL, &[0., 0.0875, 0., 0., -0.0875, 0.], &[0.; 6]);
    match Profile::from_bytes(degenerate) {
        Err(BinauralError::SofaLoadFailed(reason)) => {
            assert!(reason.contains("Degenerate [0,0,0]") && reason.contains("M=0"));
        }
        Ok(_) => panic!("expected degenerate ReceiverPosition rejection"),
        Err(other) => panic!("expected degenerate ReceiverPosition rejection, got {other:?}"),
    }
    refused(
        changed(&[0., 0., 0., 1., 0., 0., 0., 0., 1.], 3, 0.),
        "ListenerView",
    );
    let source = [0., 0., 1., 90., 0., 1., 180., 0., 1., -90., 0., 1.];
    for (index, v) in [(2, 0.), (1, 91.), (3, f64::NAN), (2, -1.)] {
        refused(changed(&source, index, v), "SourcePosition");
    }
    refused(
        include_bytes!("../../tests/data/RMN-IR.sofa").to_vec(),
        "Data.IR axes",
    );
    refused(
        include_bytes!("../../tests/data/MRN-RI.sofa").to_vec(),
        "Data.Delay axes",
    );
    // Receiver counts and payload lengths alone never identify a convention.
    assert!(Profile::from_bytes(MIMO.to_vec()).is_err());
    assert!(RoomProfile::from_bytes(CARDINAL.to_vec()).is_err());
}

#[test]
fn hrir_direction_zero_and_nonfinite_are_rejected_before_normalization() {
    for direction in [
        [0.0, 0.0, 0.0],
        [f32::NAN, 0.0, 1.0],
        [f32::INFINITY, 0.0, 1.0],
    ] {
        let error = normalize_direction(direction, 7).expect_err("invalid direction accepted");
        match error {
            BinauralError::SofaLoadFailed(reason) => {
                assert!(reason.contains("index 7"));
                assert!(reason.contains("non-finite or zero radius"));
            }
            other => panic!("expected SOFA load failure, got {other:?}"),
        }
    }
}

fn near(a: f32, b: f32, tolerance: f32) {
    assert!(
        (a - b).abs() <= tolerance,
        "{a} vs {b}, tolerance {tolerance}"
    );
}

fn near_vector(a: [f32; 3], b: [f32; 3]) {
    for (x, y) in a.into_iter().zip(b) {
        near(x, y, 1e-6);
    }
}

fn peak(samples: &[f32]) -> usize {
    samples
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.abs().total_cmp(&b.abs()))
        .unwrap()
        .0
}

#[test]
fn variable_rate_hrir_preserves_elapsed_time_ear_order_and_listener_coordinates() {
    let raw = raw_hrir(MULTIRATE.to_vec()).unwrap();
    assert_eq!(raw.taps, 558);
    assert_eq!(raw.measurements[0].frames, 558);
    assert_eq!(raw.measurements[1].frames, 256);
    assert!(raw.measurements[0].reversed_ears);
    assert!(!raw.measurements[1].reversed_ears);
    near_vector(raw.directions[0], [0., 1., 0.]);
    let a = std::f32::consts::FRAC_1_SQRT_2;
    near_vector(raw.directions[1], [0., -a, -a]);
    near(raw.radius, 0.08, 1e-7);
    for (j, channel) in raw.ir.chunks_exact(raw.taps).enumerate() {
        assert_eq!(peak(channel), [160, 160, 80, 80][j]);
        near(channel.iter().sum::<f32>(), [1., 0.5, 0.5, 1.][j], 0.001);
        assert!(
            channel[raw.measurements[j / 2].frames..]
                .iter()
                .all(|&v| v == 0.)
        );
    }
    let ratio = 160. / 147.;
    let asset = container::read(MULTIRATE.to_vec(), Kind::Hrir).unwrap();
    near(asset.delays[0] as f32, 1.25 * ratio, 1e-6);
    near(asset.delays[1] as f32, 0.25 * ratio, 1e-6);
    assert_eq!(asset.delays[2..], [0.125, 0.625]);
    assert_eq!(raw.delays, [[ratio, 0.], [0., 0.5]]);
    let profile = Profile::from_bytes(MULTIRATE.to_vec()).unwrap();
    near(profile.delay(FRAC_PI_2, 0., 0.08), -ratio, 1e-4);
    near(profile.delay(-FRAC_PI_2, -FRAC_PI_2 / 2., 0.08), 0.5, 1e-4);
}

#[test]
fn ari_exception_repairs_static_labels_only_for_the_legacy_writer() {
    for v in ["0.9.0", "1.0.3", "1.1.0"] {
        assert!(container::legacy_ari_version(v));
    }
    for v in [
        "", "1", "1.0", "1.1.1", "1.10.0", "2.0.0", "+1.0.2", "1.1.0x", "1.1.0.1",
    ] {
        assert!(!container::legacy_ari_version(v));
    }
    let ari = include_bytes!("../../tests/data/MRN-ARI.sofa");
    let p = Profile::from_bytes(ari.to_vec()).unwrap();
    for m in p.measurements() {
        assert!(m.corrected_ari_positions && !m.reversed_ears);
        near_vector(m.receiver_positions_m[0], [0., 0.0875, 0.]);
        near_vector(m.receiver_positions_m[1], [0., -0.0875, 0.]);
    }
    let h = p.kernel(FRAC_PI_2, 0., 0.0875);
    near(h.itd, 15.5, 1e-4);
    near(h.ears[0][0] / h.ears[1][0], 7., 1e-4);
    // No legacy writer signature: reorder both the IR and delay as specified.
    let swapped = replace_numbers(
        CARDINAL,
        &[0., 0.0875, 0., 0., -0.0875, 0.],
        &[0., -0.0875, 0., 0., 0.0875, 0.],
    );
    let p = Profile::from_bytes(swapped).unwrap();
    assert!(
        p.measurements()
            .iter()
            .all(|m| !m.corrected_ari_positions && m.reversed_ears)
    );
    let h = p.kernel(FRAC_PI_2, 0., 0.0875);
    near(h.itd, -15.5, 1e-4);
    near(h.ears[1][0] / h.ears[0][0], 7., 1e-4);
}

#[test]
fn hrir_signed_delay_does_not_quantize_the_difference_at_a_long_time_origin() {
    let original = [0., 0., 0., 1.5, 0., 0., 1.5, 0., 0., 0., 0., 0.];
    for offset in [-475_000., 475_000.] {
        let mut values = [offset; 12];
        values[3] += 1.503;
        values[6] += 1.503;
        let bytes = replace_numbers(CARDINAL, &original, &values);
        let p = Profile::from_bytes(bytes).unwrap();
        assert_eq!(p.metadata().delay_origin_shift_samples, (-offset).max(0.));
        near(p.delay(FRAC_PI_2, 0., 0.0875), 15.503, 1e-4);
        near(p.delay(-FRAC_PI_2, 0., 0.0875), -15.503, 1e-4);
    }
    for delta in [[-480_000., 1.], [-480_001., -480_001.]] {
        let mut values = [0.; 12];
        values[..2].copy_from_slice(&delta);
        refused(replace_numbers(CARDINAL, &original, &values), "Data.Delay");
    }
}

#[test]
fn spherical_up_and_causal_mimo_share_one_clock_and_one_basis() {
    // View uses mixed angular units on one file, explicit Up on the other.
    // With +Y upwards a +90 degree source lies directly above the listener.
    let a = include_bytes!("../../tests/data/MRNE-MRE-inherited.sofa");
    let b = include_bytes!("../../tests/data/MREN-MRE-explicit.sofa");
    let inherited = RoomProfile::from_bytes(a.to_vec()).unwrap();
    let explicit = RoomProfile::from_bytes(b.to_vec()).unwrap();
    let expected_delay = [[3., 6.75, 0., 1.125], [0.25, 0.75, 0.9375, 2.3125]];
    let gains = [[3., 4., 1., 2.], [5., 6., 7., 8.]];
    for room in [&inherited, &explicit] {
        assert_eq!(room.metadata().delay_origin_shift_samples, 0.75);
        for (m, info) in room.measurements().iter().enumerate() {
            near_vector(info.listener.up, [0., 1., 0.]);
            near_vector(info.source.up, [0., 0., 1.]);
            near_vector(room.emitter_relative_m(m, 0).unwrap(), [0., 0., 1.]);
            near_vector(
                room.emitter_relative_m(m, 1).unwrap(),
                [if m == 0 { -1. } else { 1. }, 0., 0.],
            );
            assert_eq!(info.frames, [1536, 256][m]);
            assert_eq!(info.reversed_ears, m == 0);
            for j in 0..4 {
                let h = room.response(m, j / 2, j % 2).unwrap();
                assert_eq!(h.samples.len(), info.frames);
                assert_eq!(h.delay_samples, expected_delay[m][j]);
                assert_eq!(peak(h.samples), [480, 128][m]);
                near(h.samples.iter().sum(), gains[m][j], 2e-5);
            }
        }
    }
    // An explicitly spherical +X Up must not fall back to the Cartesian
    // default when parallel to the first measurement's forward axis.
    let invalid = replace_numbers(b, &[90., 0., 1.], &[0., 0., 1.]);
    assert!(matches!(
        RoomProfile::from_bytes(invalid),
        Err(BinauralError::SofaLoadFailed(ref msg)) if msg.contains("ListenerUp")
    ));
    let delays = [-0.5, 0.25, 1.5, 4., -2., 0., 0.75, 6.25];
    let mut long = [0.; 8];
    long[4] = 1_920_000.;
    let file = RoomProfile::from_bytes(replace_numbers(a, &delays, &long)).unwrap();
    assert_eq!(file.response(1, 0, 0).unwrap().delay_samples, 480_000.);
    long[4] += 0.1;
    assert!(
        matches!(RoomProfile::from_bytes(replace_numbers(a, &delays, &long)), Err(BinauralError::SofaLoadFailed(ref msg)) if msg.contains("Data.Delay"))
    );
}

#[test]
fn equal_length_singleton_delay_extensions_do_not_fake_an_itd() {
    // MI and IR both contain two values here. MI broadcasts over ears.
    for (bytes, second) in [
        (&include_bytes!("../../tests/data/MRN-MI.sofa")[..], 1.25),
        (&include_bytes!("../../tests/data/MRN-II.sofa")[..], 0.25),
    ] {
        let raw = raw_hrir(bytes.to_vec()).unwrap();
        let asset = container::read(bytes.to_vec(), Kind::Hrir).unwrap();
        for &v in &asset.delays[..2] {
            near(v as f32, 0.25 * 160. / 147., 1e-6);
        }
        assert_eq!(asset.delays[2..], [second * 0.5; 2]);
        assert_eq!(raw.delays, [[0.; 2]; 2]);
    }
}

#[test]
fn room_axes_are_named_even_when_m_r_e_n_are_all_two() {
    for (bytes, ir_axes, delay_axes) in [
        (MIMO, "MRNE", "MRE"),
        (
            &include_bytes!("../../tests/data/MREN-MRE.sofa")[..],
            "MREN",
            "MRE",
        ),
        (
            &include_bytes!("../../tests/data/MRNE-IRI.sofa")[..],
            "MRNE",
            "IRI",
        ),
        (
            &include_bytes!("../../tests/data/MRNE-MRI.sofa")[..],
            "MRNE",
            "MRI",
        ),
        (
            &include_bytes!("../../tests/data/MREN-IRE.sofa")[..],
            "MREN",
            "IRE",
        ),
    ] {
        let room = RoomProfile::from_bytes(bytes.to_vec()).unwrap();
        assert_eq!(room.metadata().ir_axes, ir_axes);
        assert_eq!(room.metadata().delay_axes, delay_axes);
        assert_eq!(room.measurements().len(), 2);
        assert_eq!(room.metadata().emitters, 2);
        assert_eq!(room.metadata().input_frames, 2);
        assert!(room.response(2, 0, 0).is_none());
        assert!(room.response(0, 2, 0).is_none());
        assert!(room.response(0, 0, usize::MAX).is_none());
        assert!(room.emitter_relative_m(usize::MAX, 0).is_none());
        // The first row is shot looking along world +y, the second along +x.
        near_vector(room.emitter_relative_m(0, 0).unwrap(), [1., 0., 0.]);
        near_vector(room.emitter_relative_m(0, 1).unwrap(), [0., 1., 0.]);
        near_vector(room.emitter_relative_m(1, 0).unwrap(), [0., 1., 0.]);
        near_vector(room.emitter_relative_m(1, 1).unwrap(), [-1., 0., 0.]);
        for m in 0..2 {
            for ear in 0..2 {
                for e in 0..2 {
                    let r = if m == 0 { 1 - ear } else { ear };
                    let response = room.response(m, ear, e).unwrap();
                    let first = (1000 * m + 100 * r + 10 * e + 1) as f32;
                    assert_eq!(response.samples, [first, first + 1.]);
                    let delay = match delay_axes {
                        "IRI" => r,
                        "MRI" => 2 * m + r,
                        "IRE" => 2 * r + e,
                        "MRE" => 4 * m + 2 * r + e,
                        _ => unreachable!(),
                    };
                    assert_eq!(response.delay_samples, delay as f64 + 0.25);
                }
            }
        }
    }
}

#[test]
fn scalar_and_full_lookups_have_the_same_delay() {
    let profile = Profile::from_bytes(CARDINAL.to_vec()).unwrap();
    for (az, el) in [(0., 0.), (FRAC_PI_2, 0.), (-0.25, 0.37), (-2.8, -1.4)] {
        for radius in [0.070, 0.0875, 0.110] {
            let itd = profile.delay(az, el, radius);
            assert_eq!(itd, profile.kernel(az, el, radius).itd);
            let seconds = profile.lookup_dtf_min_phase(az, el, radius, &mut [], &mut []);
            near(seconds * 48000., itd, 2e-6);
            near(
                profile.weighted_delay(profile.weights(az, el), radius),
                itd,
                1e-5,
            );
        }
    }
    near(profile.delay(FRAC_PI_2, 0., 0.105), 15.5 * 1.2, 1e-4);
}

#[test]
fn sinc_resampler_has_no_extra_common_delay_and_suppresses_aliasing() {
    let mut converter = resample::Converter::default();
    for rate in [44100, 48000, 96000] {
        let mut input = vec![0.; rate as usize / 25];
        let mut output = vec![0.; 1920];
        input[rate as usize / 50] = 1.;
        converter.convert(&input, rate, &mut output).unwrap();
        assert_eq!(peak(&output), 960);
        let centroid = output
            .iter()
            .enumerate()
            .map(|(i, &v)| (i as f64 - 960.) * f64::from(v))
            .sum::<f64>();
        assert!(
            centroid.abs() < 0.001,
            "{rate} Hz impulse timing {centroid}"
        );
        near(output.iter().sum::<f32>(), 1., 2e-5);
        let power = |freq: f64| {
            let (re, im) = output
                .iter()
                .enumerate()
                .fold((0., 0.), |(re, im), (i, &v)| {
                    let (s, c) = (std::f64::consts::TAU * freq * i as f64 / 48_000.).sin_cos();
                    (re + f64::from(v) * c, im + f64::from(v) * s)
                });
            re.hypot(im)
        };
        for hz in [31.5, 1500., 20000.] {
            assert!((power(hz) - 1.).abs() < 1e-4);
        }
        if rate == 96_000 {
            for (i, sample) in input.iter_mut().enumerate() {
                *sample = (std::f64::consts::TAU * 26400. * i as f64 / 96_000.).sin() as f32;
            }
            converter.convert(&input, rate, &mut output).unwrap();
            let rms = (output[480..1440]
                .iter()
                .map(|&v| f64::from(v).powi(2))
                .sum::<f64>()
                / 960.)
                .sqrt();
            assert!(rms < 1e-5, "26.4 kHz alias RMS {rms}");
        }
    }
}

#[test]
fn bounded_sinc_keeps_time_and_gain_for_extreme_and_coprime_rates() {
    let mut converter = resample::Converter::default();
    for rate in [
        8_000, 11_025, 16_000, 32_000, 47_999, 48_001, 88_200, 176_400, 191_999, 192_000,
    ] {
        let original = raw_hrir(changed(&[48000.], 0, f64::from(rate))).unwrap();
        assert_eq!(original.measurements[0].sample_rate_hz, rate);
        near(original.delays[1][1], 1.5 * 48_000. / rate as f32, 1e-6);
        let mut input = vec![0.; rate as usize / 20];
        let mut out = vec![0.; resample::output_frames(input.len(), rate)];
        let origin = input.len() / 2 + 7;
        input[origin] = 1.;
        let time = (origin * 48_000) as f64 / f64::from(rate);
        converter.convert(&input, rate, &mut out).unwrap();
        let peak_frame = peak(&out);
        assert!((peak_frame as f64 - time).abs() <= 0.5001);
        let moment = out
            .iter()
            .enumerate()
            .map(|(i, &v)| (i as f64 - time) * f64::from(v))
            .sum::<f64>();
        assert!(
            moment.abs() < 0.001,
            "{rate} Hz, first moment error {moment}"
        );
        near(out.iter().sum(), 1., 2e-5);
        for hz in [31.5, 1500., f64::from(rate.min(48_000)) * 0.4] {
            let response: realfft::num_complex::Complex64 = out
                .iter()
                .enumerate()
                .map(|(i, &x)| {
                    realfft::num_complex::Complex64::from_polar(
                        f64::from(x),
                        std::f64::consts::TAU * hz * (i as f64 - time) / 48000.,
                    )
                })
                .sum();
            assert!(
                (response - 1.).norm() < 1e-4,
                "{rate} Hz, {hz} Hz tone {response}"
            );
        }
        if rate >= 88_200 {
            for (i, x) in input.iter_mut().enumerate() {
                *x = (std::f64::consts::TAU * 26400. * i as f64 / f64::from(rate)).sin() as f32;
            }
            converter.convert(&input, rate, &mut out).unwrap();
            let rms = (out[480..1440]
                .iter()
                .map(|&v| f64::from(v).powi(2))
                .sum::<f64>()
                / 960.)
                .sqrt();
            assert!(rms < 1e-5, "{rate} Hz, alias RMS {rms}");
        }
        println!(
            "SOFA input {rate} Hz, peak {peak_frame} at {time:.6}, first moment error {moment:.8}"
        );
    }
    assert!(converter.convert(&[1.], 0, &mut [0.]).is_err());
    assert!(converter.convert(&[1.], 48_000, &mut [0.; 2]).is_err());
}

#[test]
fn low_rate_hrir_preserves_interaural_phase_when_one_ear_starts_at_sample_zero() {
    use realfft::num_complex::Complex64 as C;
    let make_ir = |lag: usize| {
        let mut ir = [0.; 12 * 32];
        for (index, ear) in ir.chunks_exact_mut(32).enumerate() {
            match index {
                2 | 7 => ear[..2].copy_from_slice(&[0.7, 0.175]),
                3 | 6 => ear[lag..lag + 2].copy_from_slice(&[0.1, 0.025]),
                _ => ear[..2].copy_from_slice(&[0.5, 0.125]),
            }
        }
        ir
    };
    let mut worst = 0_f64;
    for rate in [8_000, 8_023, 11_025, 12_000, 16_000, 22_050, 32_000] {
        // Choose Data.Delay so the physical delay is exactly 300 us at
        // every input clock, independent of the IR's own arrival lag.
        for lag in [1, 2, 3, 4, 5, 6, 7, 8, 14] {
            let original = [0., 0., 0., 1.5, 0., 0., 1.5, 0., 0., 0., 0., 0.];
            let mut delays = [0.; 12];
            delays[3] = f64::from(rate) * 0.0003 - lag as f64;
            delays[6] = delays[3];
            let bytes = changed(&[48000.], 0, f64::from(rate));
            let bytes = replace_numbers(&bytes, &make_ir(14), &make_ir(lag));
            let p = Profile::from_bytes(replace_numbers(&bytes, &original, &delays)).unwrap();
            assert_eq!(
                p.measurements()[0].frames,
                resample::output_frames(32, rate)
            );
            for side in [-1_f32, 1.] {
                let k = p.kernel(FRAC_PI_2 * side, 0., 0.0875);
                for hz in [31.5, 40., 50., 63., 100., 125., 250., 500., 1000., 1500.] {
                    let omega = std::f64::consts::TAU * hz / 48_000.;
                    let z = C::from_polar(1., -omega);
                    let [l, r] = k.ears.map(|ir| {
                        ir.iter()
                            .rev()
                            .fold(C::default(), |h, &x| h * z + f64::from(x))
                    });
                    let itd = f64::from(k.itd) + (l * r.conj()).arg() / omega;
                    let error = (itd * 1e6 / 48_000. - f64::from(side) * 300.).abs();
                    worst = worst.max(error);
                    assert!(
                        error < 20.,
                        "{rate} Hz input, {lag} sample lag, {hz} Hz tone, {side} side, {error} us"
                    );
                }
            }
        }
    }
    println!("Low-rate tap-zero maximum phase error {worst:.6} us");
    // The guard may use only the available analysis buffer, and never
    // changes the accepted range of recording lengths.
    for capacity in [192, 203, 204, 1500, 4096] {
        let guard = resample::hrir_guard(32, 8000, capacity);
        assert!(resample::output_frames(32 + 2 * guard, 8000) <= capacity);
    }
}

fn verify_measured(profile: &Profile, count: usize, rate: u32, frames: usize) {
    assert_eq!(profile.measurements().len(), count);
    assert_eq!(profile.refinement().measured, count);
    assert_eq!(
        profile.directions().len(),
        count + profile.refinement().added
    );
    assert_eq!(profile.measured_areas().len(), count);
    assert_eq!(profile.metadata().ir_axes, "MRN");
    assert_eq!(profile.metadata().input_frames, 256);
    assert_eq!(profile.metadata().delay_axes, "IR");
    assert!(
        profile
            .measurements()
            .iter()
            .all(|m| m.sample_rate_hz == rate && m.frames == frames)
    );
    assert_eq!(profile.sample_rate(), 48_000);
    assert_eq!(profile.min_phase_taps(), 128);
    // At the direction with the strongest intrinsic filter lag, scaling
    // only the residual by a radius ratio would give the largest time error.
    let (i, lag) = profile
        .kernels
        .iter()
        .zip(&profile.total_itd)
        .map(|(k, &total)| total - k.itd)
        .enumerate()
        .max_by(|(_, x), (_, y)| x.abs().total_cmp(&y.abs()))
        .unwrap();
    let [x, y, z] = profile.directions()[i];
    let (az, el) = (y.atan2(x), z.atan2(x.hypot(y)));
    let nominal = profile.reference_radius_m();
    let measured = profile.kernel(az, el, nominal);
    let inherent = crate::dtf::intrinsic_delay(&[measured]).unwrap()[0];
    near(inherent, lag, 0.005);
    let mut worst = 0_f32;
    for radius in [0.070, 0.0875, 0.110] {
        let scaled = profile.kernel(az, el, radius);
        assert_eq!(scaled.ears, measured.ears);
        let target = (measured.itd + inherent) * (radius / nominal);
        let rendered = scaled.itd + inherent;
        worst = worst.max((rendered - target).abs());
        near(rendered, target, 0.005);
        near(
            profile.weighted_delay(profile.weights(az, el), radius),
            target,
            0.005,
        );
        near(profile.delay(az, el, radius), scaled.itd, 1e-5);
    }
    println!(
        "max intrinsic ITD {lag:.6} samples at anchor {i}, max scaling error {worst:.6} samples"
    );
    // On real asymmetric heads check lateral ordering rather than requiring
    // a perfectly symmetric median plane.
    let left = profile.delay(FRAC_PI_2, 0., profile.reference_radius_m());
    let right = profile.delay(-FRAC_PI_2, 0., profile.reference_radius_m());
    assert!(left > 0. && right < 0., "left {left} right {right}");
    println!(
        "SOFA {count} directions, {rate} Hz -> {frames} frames; lateral ITD {left:.6}/{right:.6} samples; {:?}",
        profile.refinement()
    );
    for i in 0..360 {
        let az = (i as f32).to_radians();
        let h = profile.kernel(az, 0., 0.11);
        assert!(h.itd.is_finite() && h.itd.abs() <= MAX_ITD);
        assert!(h.ears.iter().flatten().all(|x| x.is_finite()));
    }
}

#[test]
fn bundled_h7_preserves_orientation_and_measured_receiver_separation() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/data/sadie-h7.sofa");
    let profile = Profile::load(path).unwrap();
    verify_measured(&profile, 2818, 48000, 256);
    near(profile.measured_radius_m().unwrap(), 0.09, 1e-7);
    near_vector(profile.directions()[0], [0., 0., -1.]);
    assert_eq!(
        profile.measured_kernels().len(),
        profile.measured_distances_m().len()
    );
    assert_eq!(
        profile.measured_total_itd().len(),
        profile.measured_kernels().len()
    );
    assert_eq!(profile.common_transfer_function().sample_rate_hz, 48_000);
    assert_eq!(
        profile.common_transfer_function().fft_len,
        (profile.common_transfer_function().magnitude.len() - 1) * 2
    );
    let phase0 = Profile::load(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/phase0.sofa"
    ))
    .unwrap();
    assert_eq!(
        phase0.measured_kernels().len(),
        phase0.measured_distances_m().len()
    );
    assert_eq!(
        phase0.metadata().provenance.title.as_deref(),
        Some("Merula synthetic six-axis test responses")
    );
    assert!(phase0.metadata().provenance.listener_short_name.is_none());
}

#[test]
#[ignore = "local HUTUBS pp2_HRIRs_measured.sofa via MERULA_TEST_HUTUBS_SOFA"]
fn external_hutubs_pp2_retains_lateral_order_and_uses_nominal_radius() {
    let path = std::env::var("MERULA_TEST_HUTUBS_SOFA").unwrap();
    let profile = Profile::load(&path).unwrap();
    verify_measured(&profile, 440, 44100, 279);
    assert!(
        profile
            .measurements()
            .iter()
            .all(|m| !m.corrected_ari_positions && !m.reversed_ears)
    );
    assert_eq!(profile.measured_radius_m(), None);
    assert_eq!(profile.reference_radius_m(), 0.0875);
    near_vector(profile.directions()[0], [0., 0., 1.]);
}

#[test]
#[ignore = "local SOFA Toolbox BRIR_CR1_KU_MICS_L.sofa via MERULA_TEST_SRIR_SOFA"]
fn external_wdr_single_room_mimo_srir_matches_measured_responses() {
    let path = std::env::var("MERULA_TEST_SRIR_SOFA").unwrap();
    let room = RoomProfile::load(&path).unwrap();
    let meta = room.metadata();
    assert_eq!(meta.convention, "SingleRoomMIMOSRIR");
    assert_eq!(meta.ir_axes, "MRNE");
    assert_eq!(meta.delay_axes, "MRI");
    assert_eq!(meta.emitters, 1);
    assert_eq!(meta.input_frames, 17_000);
    assert_eq!(room.measurements().len(), 360);
    for (m, measurement) in room.measurements().iter().enumerate() {
        near_vector(measurement.listener.up, [0., 0., 1.]);
        assert_eq!(measurement.sample_rate_hz, 48_000);
        assert_eq!(measurement.frames, 17_000);
        for ear in 0..2 {
            let response = room.response(m, ear, 0).unwrap();
            assert_eq!(response.samples.len(), 17_000);
            assert_eq!(response.delay_samples, 0.);
        }
    }
    // Independent reference values from the recording, not from its renderer.
    for (m, azimuth, ild) in [
        (0, 35.695_97, 7.08583),
        (36, -0.304033, 0.210235),
        (90, -54.304035, -7.094761),
    ] {
        let [x, y, _] = room.emitter_relative_m(m, 0).unwrap();
        let left = room.response(m, 0, 0).unwrap().samples;
        let right = room.response(m, 1, 0).unwrap().samples;
        let power = |samples: &[f32]| samples.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>();
        let angle = y.atan2(x).to_degrees();
        let level = (10. * (power(left) / power(right)).log10()) as f32;
        println!(
            "WDR row {m} angle {angle:.6} degrees, peaks {}/{}, ILD {level:.6} dB",
            peak(left),
            peak(right)
        );
        near(angle, azimuth, 1e-4);
        near(level, ild, 1e-4);
        if m == 0 {
            assert_eq!((peak(left), peak(right)), (109, 124));
        }
    }
}

#[test]
fn short_onset_and_fractional_delay_stay_in_sync_across_asset_rates() {
    for rate in [44100., 48000., 96000.] {
        // The near ear starts on the very first sample. The far ear starts
        // 14 samples later and has another 1.5 samples in Data.Delay.
        let profile = Profile::from_bytes(changed(&[48000.], 0, rate)).unwrap();
        let kernel = profile.kernel(FRAC_PI_2, 0., 0.0875);
        let inherent = crate::dtf::intrinsic_delay(&[kernel]).unwrap()[0];
        let error = (kernel.itd + inherent) / 48_000. - 15.5 / rate as f32;
        assert!(
            error.abs() < 20e-6,
            "{rate} Hz timing error {} us",
            error * 1e6
        );
    }
}

#[test]
fn equal_direction_measurements_at_distinct_distances_are_ambiguous() {
    let original = [0., 0., 1., 90., 0., 1., 180., 0., 1., -90., 0., 1.];
    let mut bytes = changed(&original, 3, 0.);
    let pattern: Vec<_> = [0f64, 0., 1., 0., 0., 1., 180., 0., 1., -90., 0., 1.]
        .into_iter()
        .flat_map(f64::to_le_bytes)
        .collect();
    let pos = bytes
        .windows(pattern.len())
        .position(|w| w == pattern)
        .unwrap()
        + 5 * 8;
    bytes[pos..pos + 8].copy_from_slice(&1.5f64.to_le_bytes());
    refused(bytes, "multiple distances");
}

#[test]
fn hrir_compensation_classification_is_explicit_and_conservative() {
    let comment = |value: &str| Provenance {
        comment: Some(value.to_owned()),
        ..Default::default()
    };
    assert_eq!(
        HrirCompensation::from_provenance(&comment("raw, uncompensated HRIR")),
        HrirCompensation::Uncompensated
    );
    assert_eq!(
        HrirCompensation::from_provenance(&comment("diffuse-field compensated")),
        HrirCompensation::DiffuseField
    );
    assert_eq!(
        HrirCompensation::from_provenance(&comment("headphone EQ applied")),
        HrirCompensation::HeadphoneEq
    );
    assert_eq!(
        HrirCompensation::from_provenance(&comment("no headphone EQ, blocked ear")),
        HrirCompensation::Unknown
    );
    assert!(!HrirCompensation::DiffuseField.permits_dfeq());
    assert!(HrirCompensation::Uncompensated.permits_dfeq());
}

#[test]
fn reused_intrinsic_delays_match_independent_extraction_on_dense_and_sparse_grids() {
    for (label, bytes, expect_refined) in [
        (
            "dense sadie-h7",
            include_bytes!("../../data/sadie-h7.sofa").as_slice(),
            false,
        ),
        (
            "sparse holdout-4oa-cap",
            include_bytes!("../../tests/data/holdout-4oa-cap.sofa").as_slice(),
            true,
        ),
    ] {
        let profile = Profile::from_bytes(bytes.to_vec()).unwrap();
        assert_eq!(profile.refinement().added > 0, expect_refined, "{label}");
        assert_eq!(profile.total_itd.len(), profile.kernels.len(), "{label}");
        let recomputed = crate::dtf::intrinsic_delay(&profile.kernels).unwrap();
        let mut worst = 0_f32;
        for (i, ((k, &stored_total), &inherent)) in profile
            .kernels
            .iter()
            .zip(&profile.total_itd)
            .zip(&recomputed)
            .enumerate()
        {
            let expected = k.itd + inherent;
            let delta = (stored_total - expected).abs();
            worst = worst.max(delta);
            assert!(
                delta < 0.005,
                "{label} dir {i}: stored {stored_total} vs recomputed {expected} (delta {delta})"
            );
        }
        println!(
            "{label}: {} directions, max total_itd delta {worst:.8} samples",
            profile.kernels.len()
        );
    }
}

/// Reproduce the radius-slope consistency check over the official v2-2
/// 48 kHz human subjects. No file enumeration or network access.
#[test]
#[ignore = "local SADIE II v2-2 H3 to H20 via MERULA_TEST_SADIE_DIR"]
fn external_sadie_v22_all_human_profiles_have_coherent_radius_adjustments() {
    let folder = std::path::PathBuf::from(std::env::var_os("MERULA_TEST_SADIE_DIR").unwrap());
    let mut rows = 0;
    let mut points = 0;
    let mut worst = 0_f32;
    for subject in 3..=20 {
        let path = folder.join(format!("H{subject}_48K_24bit_256tap_FIR_SOFA.sofa"));
        let p =
            Profile::load(path.to_str().unwrap()).unwrap_or_else(|e| panic!("H{subject}: {e:?}"));
        let measurements = p.measurements();
        assert_eq!(measurements.len(), if subject < 10 { 2818 } else { 2114 });
        assert!(
            measurements
                .iter()
                .all(|m| m.sample_rate_hz == 48000 && m.frames == 256)
        );
        rows += measurements.len();
        points += p.directions().len();
        let mut max_error = 0_f32;
        for &[x, y, z] in p.directions() {
            let (az, el) = (y.atan2(x), z.atan2(x.hypot(y)));
            let nominal = 0.0875;
            let total = p.weighted_delay(p.weights(az, el), nominal);
            let fixed = p.delay(az, el, nominal);
            for radius in [0.070, 0.110] {
                let direct = p.kernel(az, el, radius).itd;
                let adjusted = fixed + total * (radius / nominal - 1.);
                assert!(direct.abs() <= MAX_ITD && adjusted.is_finite());
                max_error = max_error.max((direct - adjusted).abs());
            }
        }
        println!(
            "H{subject} measured={}, added={}, max delay delta {max_error:.8} samples",
            measurements.len(),
            p.refinement().added
        );
        assert!(max_error < 5e-5, "H{subject} error {max_error} samples");
        worst = worst.max(max_error);
    }
    println!(
        "{rows} measured anchors, {points} vertices including refinement, max delta {worst:.8} samples"
    );
    assert_eq!(rows, 42980);
}

#[test]
fn hrir_44k_and_96k_leading_energy_and_pre_padded_guards() {
    // CARDINAL has energy starting at sample 0 (within the first 32 samples),
    // so both 44.1 kHz and 96 kHz HRIRs keep the symmetric pre-ringing guard.
    for (rate, expected_frames, expected_taps) in [(44_100, 35, 244), (96_000, 16, 112)] {
        let asset = container::read(changed(&[48_000.], 0, f64::from(rate)), Kind::Hrir).unwrap();
        assert_eq!(asset.taps, expected_taps, "{rate} Hz leading-energy taps");
        assert_eq!(asset.ir.len(), 6 * 2 * expected_taps);
        assert!(
            asset
                .measurements
                .iter()
                .all(|m| m.sample_rate_hz == rate && m.frames == expected_frames)
        );
    }

    // MULTIRATE has arrivals at samples 147 and 160 (zero in ..32), so neither
    // 44.1 kHz nor 96 kHz adds a guard and in-place compaction shrinks taps.
    for (rate, expected_taps, expected_peaks) in [
        (44_100, 558, [160, 160, 174, 174]),
        (96_000, 256, [74, 74, 80, 80]),
    ] {
        let bytes = replace_numbers(
            MULTIRATE,
            &[44_100., 96_000.],
            &[f64::from(rate), f64::from(rate)],
        );
        let asset = container::read(bytes, Kind::Hrir).unwrap();
        assert_eq!(asset.taps, expected_taps, "{rate} Hz pre-padded taps");
        assert_eq!(asset.ir.len(), 2 * 2 * expected_taps);
        assert!(
            asset
                .measurements
                .iter()
                .all(|m| m.sample_rate_hz == rate && m.frames == expected_taps)
        );
        for (j, channel) in asset.ir.chunks_exact(asset.taps).enumerate() {
            assert_eq!(peak(channel), expected_peaks[j], "{rate} Hz channel {j}");
            near(channel.iter().sum::<f32>(), [1., 0.5, 0.5, 1.][j], 0.001);
        }
    }
}

#[test]
fn multirate_hrir_partial_guards_compact_and_zero_pad_shorter_rows() {
    // Row 0 at 32 kHz gets a 96-sample guard (1056 taps); row 1 at 96 kHz is
    // pre-padded and unguarded (256 taps), so row 1 must be zero-padded to 1056.
    let low_then_high = replace_numbers(MULTIRATE, &[44_100., 96_000.], &[32_000., 96_000.]);
    let asset = container::read(low_then_high, Kind::Hrir).unwrap();
    assert_eq!(asset.taps, 1056);
    assert_eq!(asset.measurements[0].frames, 768);
    assert_eq!(asset.measurements[1].frames, 256);
    for (j, channel) in asset.ir.chunks_exact(asset.taps).enumerate() {
        near(channel.iter().sum::<f32>(), [1., 0.5, 0.5, 1.][j], 0.001);
        if j < 2 {
            assert_eq!(peak(channel), 365);
        } else {
            assert_eq!(peak(channel), 80);
            assert!(channel[256..].iter().all(|&v| v == 0.));
        }
    }

    // Row 0 at 44.1 kHz is pre-padded (558 taps, no guard); row 1 at 32 kHz
    // gets a 96-sample guard (1056 taps), so row 0 must be zero-padded to 1056.
    let high_then_low = replace_numbers(MULTIRATE, &[44_100., 96_000.], &[44_100., 32_000.]);
    let asset = container::read(high_then_low, Kind::Hrir).unwrap();
    assert_eq!(asset.taps, 1056);
    assert_eq!(asset.measurements[0].frames, 558);
    assert_eq!(asset.measurements[1].frames, 768);
    for (j, channel) in asset.ir.chunks_exact(asset.taps).enumerate() {
        near(channel.iter().sum::<f32>(), [1., 0.5, 0.5, 1.][j], 0.001);
        if j < 2 {
            assert_eq!(peak(channel), 160);
            assert!(channel[558..].iter().all(|&v| v == 0.));
        } else {
            assert_eq!(peak(channel), 384);
        }
    }

    // Row 0 at 44.1 kHz is pre-padded (558 taps < max_taps 767) and row 1 is
    // 48 kHz (512 taps). Compaction must shrink stride to 558 and keep zeros
    // in row 1's 512..558 tail.
    let compacted_mixed = replace_numbers(MULTIRATE, &[44_100., 96_000.], &[44_100., 48_000.]);
    let asset = container::read(compacted_mixed, Kind::Hrir).unwrap();
    assert_eq!(asset.taps, 558);
    assert_eq!(asset.ir.len(), 2 * 2 * 558);
    assert_eq!(asset.measurements[0].frames, 558);
    assert_eq!(asset.measurements[1].frames, 512);
    for (j, channel) in asset.ir.chunks_exact(asset.taps).enumerate() {
        near(channel.iter().sum::<f32>(), [1., 0.5, 0.5, 1.][j], 0.001);
        if j < 2 {
            assert_eq!(peak(channel), 160);
        } else {
            assert_eq!(peak(channel), 160);
            assert!(channel[512..].iter().all(|&v| v == 0.));
        }
    }
}

#[test]
fn converter_reuses_scratch_buffer_across_varying_lengths_without_state_leakage() {
    let mut shared = resample::Converter::default();
    let cases = [
        (44_100_u32, 32_usize, 5_usize),
        (96_000, 224, 100),
        (44_100, 704, 250),
        (44_100, 48, 12),
        (96_000, 1024, 512),
        (96_000, 32, 0),
        (44_100, 512, 147),
        (96_000, 128, 63),
    ];
    for (case_idx, (rate, len, impulse_pos)) in cases.into_iter().enumerate() {
        let mut input = vec![0.0_f32; len];
        input[impulse_pos] = 1.0;
        if impulse_pos + 1 < len {
            input[impulse_pos + 1] = -0.35 * ((case_idx as f32 + 1.0) * 0.25);
        }
        let out_len = resample::output_frames(len, rate);
        let mut reused_out = vec![f32::NAN; out_len];
        let mut fresh_out = vec![f32::NAN; out_len];
        shared.convert(&input, rate, &mut reused_out).unwrap();
        let mut fresh = resample::Converter::default();
        fresh.convert(&input, rate, &mut fresh_out).unwrap();
        assert_eq!(
            reused_out.len(),
            fresh_out.len(),
            "case {case_idx} ({rate} Hz, len {len})"
        );
        for (i, (&got, &expected)) in reused_out.iter().zip(&fresh_out).enumerate() {
            assert_eq!(
                got.to_bits(),
                expected.to_bits(),
                "case {case_idx} ({rate} Hz, len {len}) sample {i}: got {got}, expected {expected}"
            );
        }
    }
}
