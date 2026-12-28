//! Predictions in this module use only the fixture's analytic specification.
//! No measured response or gain from a withheld row enters the training SOFA.
use std::f64::consts::PI;

pub const M: usize = 1320;
pub const TEST_ROWS: usize = M / 11;

pub fn direction(index: usize) -> [f64; 3] {
    let z = 1. - (2 * index + 1) as f64 / M as f64;
    let (s, c) = (index as f64 * PI * (3. - 5_f64.sqrt())).sin_cos();
    let r = (1. - z * z).sqrt();
    [r * c, r * s, z]
}

pub fn withheld() -> impl Iterator<Item = [f64; 3]> {
    (5..M).step_by(11).map(direction)
}

// The generator uses NumPy's Legendre series. Use explicit polynomials
// and the full-sphere integral of P_n^2 = 1/(2n+1) here. This also checks
// the joint diffuse-field normalization rather than renormalizing the test
// directions after rendering.
pub fn pressure(degree: u8, side: f64) -> [f64; 2] {
    let fourth = if degree == 4 { 0.07_f64 } else { 0. };
    let power = 1.
        + 0.16_f64.powi(2) / 3.
        + 0.08_f64.powi(2) / 5.
        + 0.095_f64.powi(2) / 7.
        + fourth.powi(2) / 9.;
    let square = side * side;
    let even =
        1. + 0.04 * (3. * square - 1.) + fourth * (35. * square * square - 30. * square + 3.) / 8.;
    let odd = 0.16 * side + 0.0475 * side * (5. * square - 3.);
    [even + odd, even - odd].map(|h| h / (2. * power).sqrt())
}
