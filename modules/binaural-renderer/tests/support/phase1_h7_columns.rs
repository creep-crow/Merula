//! Exercise the phase-aligned, cached H7 MagLS-PC filters after all three
//! head-radius banks and their common / lateral supplements are prepared.
//! A source direction excites multiple planes. Inject here to isolate each.
use super::Head;
use crate::hoa_fir::StereoFir;

#[test]
fn h7_shared_columns_match_direct_fir_across_carrier_changes() {
    let h7 = Head::builtin().unwrap();
    let prepared = h7.single.get_or_init(|| h7.solve(false)).as_ref().unwrap();
    let corrections = prepared.mag_corrections.as_ref().unwrap();
    assert_eq!(prepared.banks.len(), 3);
    for (index, n) in [16, 25].into_iter().enumerate() {
        let extra = &corrections[index].filters;
        assert_eq!(extra.len(), 32);
        for (i, h) in extra.iter().enumerate() {
            let sign = if i < 16 { 1. } else { -1. };
            assert!(
                h.iter().all(|[l, r]| *r == sign * l),
                "wrong M/S parity in plane {i}"
            );
        }
        let width = n + extra.len();
        for (radius, banks) in prepared.banks.iter().enumerate() {
            let primary = &banks[index];
            assert_eq!(primary.len(), n);
            let mut fir = StereoFir::with_shared_residual(primary, extra).unwrap();
            let mut worst = 0_f64;
            for (channel, h) in primary.iter().chain(extra).enumerate() {
                fir.reset();
                let mut actual = vec![[0.; 2]; 1024];
                let mut expected = vec![[0_f64; 2]; actual.len()];
                assert!(
                    h.iter().flatten().any(|v| v.abs() > 1e-7),
                    "silent prepared filter, bank {radius}, channel {channel}"
                );
                // The carrier changes inside an FFT hop, with unfinished
                // responses in both the direct head and the partitioned tail.
                let mut start = 0;
                for (frames, pulse) in [
                    (480, Some((479, 0.5))),
                    (17, None),
                    (63, Some((33, -0.5))),
                    (1, None),
                    (31, None),
                    (432, None),
                ] {
                    let out = &mut actual[start..start + frames];
                    if let Some((t, amplitude)) = pulse {
                        let mut input = vec![0.; width * frames];
                        input[channel * frames + t] = amplitude;
                        fir.process_add(&input, out);
                        // Direct time-domain convolution with no FFT,
                        // channel folding, packing or state reuse.
                        for (v, tap) in expected[start + t..].iter_mut().zip(h) {
                            for ear in 0..2 {
                                v[ear] += f64::from(amplitude) * f64::from(tap[ear]);
                            }
                        }
                    } else {
                        // This bank gets only ACNs while a sibling carries
                        // new supplements. Older samples must keep ringing.
                        fir.process_acn_add(&vec![0.; n * frames], out);
                    }
                    start += frames;
                }
                assert_eq!(start, actual.len());
                for (i, (y, target)) in actual.iter().zip(&expected).enumerate() {
                    for ear in 0..2 {
                        let error = (f64::from(y[ear]) - target[ear]).abs();
                        assert!(
                            error < 3.162_277_660_168_379e-6,
                            "H7 {n}+32 bank {radius} channel {channel} frame {i} ear {ear}: error {error:e}"
                        );
                        worst = worst.max(error);
                    }
                }
            }
            eprintln!(
                "H7 MagLS-PC bank {radius}, {n} ACNs + 32 shared modes: peak residual {worst:e}"
            );
        }
    }
}
