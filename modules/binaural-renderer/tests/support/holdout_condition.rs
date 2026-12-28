//! Measure the irregular-grid upsampler separately from the full-sphere
//! decoder projection. The two normal matrices use different bases and priors.
use super::{Fit, Mesh};
use crate::sofa::Profile;

// Independently bracket the extremes of a real symmetric matrix. A shift
// lies below its smallest eigenvalue iff every LDLᵀ pivot is positive.
// Applying the same check to -A gives the opposite endpoint.
fn minimum(matrix: &[Vec<f64>], sign: f64, bound: f64) -> f64 {
    let n = matrix.len();
    let (mut lo, mut hi) = (-bound, bound);
    let mut l = vec![vec![0.; n]; n];
    let mut d = vec![0.; n];
    for _ in 0..48 {
        let shift = 0.5 * (lo + hi);
        let mut positive = true;
        for i in 0..n {
            for j in 0..=i {
                let sum = (0..j).map(|k| l[i][k] * d[k] * l[j][k]).sum::<f64>();
                let e = sign * matrix[i][j] - sum;
                if i == j {
                    d[i] = e - shift;
                    if d[i] <= 0. || !d[i].is_finite() {
                        positive = false;
                        break;
                    }
                } else {
                    l[i][j] = e / d[j];
                }
            }
            if !positive {
                break;
            }
        }
        if positive {
            lo = shift;
        } else {
            hi = shift;
        }
    }
    lo
}

fn condition(normal: &[Vec<f64>]) -> f64 {
    let trace = normal
        .iter()
        .enumerate()
        .map(|(i, row)| row[i])
        .sum::<f64>();
    let low = minimum(normal, 1., trace);
    let high = -minimum(normal, -1., trace);
    assert!(low > 0. && high >= low);
    high / low
}

#[test]
fn missing_lower_cap_uses_a_well_conditioned_regularized_fit() {
    let head =
        Profile::from_bytes(include_bytes!("../data/holdout-4oa-cap.sofa").to_vec()).unwrap();
    let sites = &head.directions()[..head.measurements().len()];
    let mesh = Mesh::build(sites).unwrap();
    let order = usize::from(head.refinement().order.unwrap());
    let fit = Fit::new(sites, &mesh, order).unwrap();
    let n = (order + 1).pow(2);
    let mut normal = vec![vec![0.; n]; n];
    for (y, &w) in fit.design.iter().zip(&fit.weights) {
        for (row, &a) in normal.iter_mut().zip(y) {
            for (g, &b) in row.iter_mut().zip(y) {
                *g += w * f64::from(a) * f64::from(b);
            }
        }
    }
    let raw = condition(&normal);
    for (i, row) in normal.iter_mut().enumerate() {
        let degree = i.isqrt() as f64;
        row[i] += 0.0015 * (degree * (degree + 1.)).powf(1.7);
    }
    let regularized = condition(&normal);
    // Test the actual stored f32 projector, not just the conditioning of the
    // independently reconstructed normal matrix: (YᵀWY + R) P = YᵀW.
    let mut worst = 0_f64;
    for (i, row) in normal.iter().enumerate() {
        for (k, (y, &w)) in fit.design.iter().zip(&fit.weights).enumerate() {
            let actual = row
                .iter()
                .zip(&fit.projector)
                .map(|(&g, p)| g * f64::from(p[k]))
                .sum::<f64>();
            worst = worst.max((actual - w * f64::from(y[i])).abs());
        }
    }
    eprintln!(
        "synthetic cap -40 deg, fit {order}OA kappa_raw={raw:.4} kappa_regularized={regularized:.4} normal residual={worst:e}"
    );
    assert!(raw > 100.);
    assert!(regularized < 100.);
    assert!(worst < 1e-7);
}
