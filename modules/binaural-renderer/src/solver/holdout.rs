//! Exercise the actual regularized projection and the finite, ear-aligned
//! decoder before adding low-frequency correction channels. 2OA is a lower
//! order control only. The public scene renderer still accepts 3OA or 4OA.
use super::*;
use crate::sofa::Profile;

#[path = "../../tests/support/holdout_sphere.rs"]
mod sphere;

fn training_profile(degree: u8, cut: bool) -> Profile {
    let bytes: &[u8] = match (degree, cut) {
        (3, false) => include_bytes!("../../tests/data/holdout-3oa.sofa"),
        (4, false) => include_bytes!("../../tests/data/holdout-4oa.sofa"),
        (4, true) => include_bytes!("../../tests/data/holdout-4oa-cap.sofa"),
        _ => unreachable!(),
    };
    let profile = Profile::from_bytes(bytes.to_vec()).unwrap();
    let mut rows = profile.directions()[..profile.measurements().len()].iter();
    let mut skipped = 0;
    // Check every original row, including order. Refined points have no
    // measured data and must not be confused with input observations.
    for i in 0..sphere::M {
        let p = sphere::direction(i);
        if i % 11 == 5 {
            skipped += 1;
        } else if !cut || p[2] >= (-40_f64).to_radians().sin() {
            for (&x, y) in rows.next().unwrap().iter().zip(p) {
                assert!((f64::from(x) - y).abs() < 1e-6, "row {i}");
            }
        }
    }
    assert!(rows.next().is_none());
    assert_eq!(skipped, sphere::TEST_ROWS);
    if cut {
        assert!(profile.refinement().largest_cap_rad > 45_f32.to_radians());
        assert!(profile.refinement().extrapolated > 0);
    }
    profile
}

// The production normal matrix is diagonal by quadrature. Re-form the full
// matrix from the actual directions, then use Gershgorin disks to include
// floating point leakage from off-diagonal terms in a condition bound.
fn condition_bound(p: &Projection) -> f64 {
    let n = p.inverse.len();
    let mut low = f64::INFINITY;
    let mut high = 0_f64;
    for i in 0..n {
        let mut row = vec![0.; n];
        for node in p.nodes {
            for (a, b) in row.iter_mut().zip(node.y) {
                *a += node.weight * node.y[i] * b;
            }
        }
        let degree = i.isqrt();
        let center = row[i] + RIDGE * (1 + degree * (degree + 1)) as f64;
        assert!((center * p.inverse[i] - 1.).abs() < 1e-6);
        row[i] = 0.;
        let radius = row.iter().map(|v| v.abs()).sum::<f64>();
        high = high.max(center + radius);
        low = low.min(center - radius);
    }
    assert!(low > 0.);
    high / low
}

fn evaluate(profile: &Profile, degree: u8, order: u8, cut: bool) -> f64 {
    let p = Projection::new(order).unwrap();
    let condition = condition_bound(&p);
    assert!(condition < 100.);
    let mut planner = RealFftPlanner::new();
    let mut field = Field::sample(&p, PREPARED_RADIUS, Some(profile), true, &mut planner).unwrap();
    let bank = solve(
        &p,
        &mut field,
        crossover(order, f64::from(PREPARED_RADIUS), true),
        true,
        REFERENCE_DELAY - BILATERAL_BASE,
        &mut planner,
    )
    .unwrap();
    assert_eq!(bank.len(), (usize::from(order) + 1).pow(2));
    let mut peak = 0_f64;
    let mut power = 0.;
    let mut count = 0;
    let mut sampled = 0_f64;
    let mut bands = crate::diffuse_power::DiffusePower::default();
    for [x, y, z] in sphere::withheld() {
        let sh = encode(y.atan2(x) as f32, z.asin() as f32, order);
        for ear in 0..2 {
            let response = (0..bank[0].len()).map(|i| {
                bank.iter()
                    .zip(&sh)
                    .map(|(h, g)| h[i][ear] * g)
                    .sum::<f32>()
            });
            bands.add(response, 1. / sphere::TEST_ROWS as f64);
        }
    }
    let diffuse = bands.worst_erb_db();
    for hz in [
        500., 1500., 2000., 2500., 3000., 3500., 4000., 8000., 16000.,
    ] {
        let omega = TAU * hz / FS;
        let z = C::from_polar(1., -omega);
        let channels: Vec<Pair> = bank
            .iter()
            .map(|fir| {
                [0, 1].map(|e| {
                    fir.iter()
                        .rev()
                        .fold(C::default(), |h, x| h * z + f64::from(x[e]))
                })
            })
            .collect();
        let mut joint = 0.;
        for [x, y, z] in sphere::withheld() {
            let sh = encode(y.atan2(x) as f32, z.asin() as f32, order);
            let truth = sphere::pressure(degree, y);
            for (ear, target) in truth.into_iter().enumerate() {
                let h = channels
                    .iter()
                    .zip(sh)
                    .map(|(c, g)| c[ear] * f64::from(g))
                    .sum::<C>();
                let error = 20. * (h.norm() / target).log10();
                assert!(error.is_finite());
                joint += h.norm_sqr();
                peak = peak.max(error.abs());
                power += error * error;
                count += 1;
            }
        }
        if (2000.0..=4000.).contains(&hz) {
            let db = 10. * (joint / sphere::TEST_ROWS as f64).log10();
            sampled = sampled.max(db.abs());
        }
    }
    let rms = (power / count as f64).sqrt();
    eprintln!(
        "synthetic d{degree} cap={cut} {order}OA training={} held={} n={count} condition<={condition:.6} RMS={rms:.5} peak={peak:.5} diffuse_ERB={diffuse:.5} sampled={sampled:.5} dB",
        profile.measurements().len(),
        sphere::TEST_ROWS
    );
    assert_eq!(count, 9 * 2 * sphere::TEST_ROWS);
    assert!(diffuse <= 1.5);
    assert!(rms < 1. && peak < 3.);
    rms
}

#[test]
fn ten_in_eleven_orders_and_truncated_sphere() {
    for (degree, cut) in [(3, false), (4, false), (4, true)] {
        let profile = training_profile(degree, cut);
        let [second, third, fourth] = [2, 3, 4].map(|n| evaluate(&profile, degree, n, cut));
        assert!(third < second);
        if degree == 4 {
            assert!(fourth < third);
        }
    }
}
