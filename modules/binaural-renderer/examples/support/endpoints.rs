//! A clean fade can still connect two audibly different steady states.
//! Measure both ears at each original direction before spatial averaging.
use super::*;

const STEP: usize = 25;
const SIZE: usize = FS as usize / STEP;
const BANDS: [(usize, usize); 6] = [
    (100, 16000),
    (100, 1500),
    (1500, 2000),
    (2000, 4000),
    (4000, 8000),
    (8000, 16000),
];

// Equal power per octave. Weight each bin by the exact integral of 1/f
// over its intersection with the band, including the two partial cells.
fn powers(spectrum: &[C]) -> [f64; BANDS.len()] {
    BANDS.map(|(lo, hi)| {
        let mut sum = 0.;
        for (i, bin) in spectrum[lo / STEP..=hi / STEP].iter().enumerate() {
            let f = (lo + i * STEP) as f64;
            let half = STEP as f64 / 2.;
            let weight = ((f + half).min(hi as f64) / (f - half).max(lo as f64)).ln();
            sum += weight * bin.norm_sqr();
        }
        assert!(sum.is_finite() && sum > 0.);
        sum / (hi as f64 / lo as f64).ln()
    })
}

fn changes([a, b]: [Stereo; 2]) -> Stereo {
    // B minus A, positive ILD toward the left.
    let level = |[l, r]: Stereo| 10. * (l + r).log10();
    let ild = |[l, r]: Stereo| 10. * (l / r).log10();
    let result = [level(b) - level(a), ild(b) - ild(a)];
    assert!(result.into_iter().all(f64::is_finite));
    result
}

fn percentiles(values: &mut [(f64, f64)]) -> [f64; 3] {
    // Sort by absolute difference, accumulate solid angle rather than
    // counting HRIRs. A dense ring near a pole covers very little area.
    values.sort_unstable_by(|a, b| a.0.abs().total_cmp(&b.0.abs()));
    let total = values.iter().map(|v| v.1).sum::<f64>();
    assert!(total.is_finite() && total > 0.);
    [0.5, 0.95, 0.99].map(|p| {
        let mut area = 0.;
        for &(value, weight) in values.iter() {
            area += weight;
            if area >= p * total {
                return value.abs();
            }
        }
        unreachable!()
    })
}

#[cfg(not(test))]
pub(super) fn run(cfg: &BinauralConfig, raw: bool) {
    let file = cfg
        .hybrid
        .sofa_path
        .as_deref()
        .unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/data/sadie-h7.sofa"));
    let profile = Profile::load(file).expect("measured endpoint profile");
    let areas = profile.measured_areas();
    let mut p = Probe::new(cfg, N, true);
    let fft = FftPlanner::new().plan_fft_forward(SIZE);
    let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
    let mut bins = vec![C::default(); SIZE];
    let mut results = Vec::with_capacity(areas.len());
    for (&xyz, &weight) in profile.directions().iter().zip(areas) {
        let d = Direction::from_sofa(xyz);
        let routes = [true, false].map(|direct| {
            let ir = p.impulse(d, direct, None);
            assert!(ir.len() <= SIZE);
            [0, 1].map(|ear| {
                bins.fill(C::default());
                for (v, h) in bins.iter_mut().zip(&ir) {
                    v.re = h[ear];
                }
                fft.process_with_scratch(&mut bins, &mut scratch);
                powers(&bins)
            })
        });
        assert!(weight.is_finite() && weight >= 0.);
        results.push((d, f64::from(weight), routes));
    }
    assert_eq!(results.len(), areas.len());
    println!(
        "DIAG endpoints measured={} radius_mm={} step_Hz={STEP} PSD=1/f",
        results.len(),
        cfg.hybrid.head_radius_m * 1000.
    );
    if raw {
        println!(
            "endpoints,az,el,solid_angle_sr,lo_Hz,hi_Hz,A_L_dB,A_R_dB,B_L_dB,B_R_dB,level_delta_dB,ILD_delta_dB"
        );
    }
    for (k, (lo, hi)) in BANDS.into_iter().enumerate() {
        let mut levels = Vec::with_capacity(results.len());
        let mut ilds = Vec::with_capacity(results.len());
        let mut peak = Worst::default();
        for &(d, weight, routes) in &results {
            let pair = routes.map(|ears| ears.map(|s| s[k]));
            let [level, ild] = changes(pair);
            levels.push((level, weight));
            ilds.push((ild, weight));
            let [[al, ar], [bl, br]] = pair.map(|ear| ear.map(|v| 10. * v.log10()));
            if raw {
                println!(
                    "endpoints,{},{},{weight},{lo},{hi},{al:.7},{ar:.7},{bl:.7},{br:.7},{level:.7},{ild:.7}",
                    d.az, d.el
                );
            }
            peak.record(level.abs(), || {
                format!(
                    "{d:?} signed_dB={level:.4} A_LR_dB=[{al:.4},{ar:.4}] B_LR_dB=[{bl:.4},{br:.4}]"
                )
            });
        }
        let sum = percentiles(&mut levels);
        let ild = percentiles(&mut ilds);
        println!(
            "DIAG endpoints Hz={lo}..{hi} abs_level_dB_p50_p95_p99={sum:.4?} abs_ILD_dB_p50_p95_p99={ild:.4?} max_abs_level_dB={:.4} {}",
            peak.value, peak.input
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_weights_keep_local_colour_and_ear_swaps_visible() {
        let flat = powers(&vec![C::new(0., 0.5); SIZE]);
        assert!(flat.iter().all(|v| (v - 0.25).abs() < 1e-12));
        let [level, ild] = changes([[1., 0.25], [0.25, 1.]]);
        assert_eq!(level, 0.);
        assert!((ild + 12.0411998).abs() < 1e-6);
        let mut grid = [(-8., 0.01), (0.5, 0.92), (-2., 0.05), (8., 0.02)];
        assert_eq!(percentiles(&mut grid), [0.5, 2., 8.]);
    }
}
