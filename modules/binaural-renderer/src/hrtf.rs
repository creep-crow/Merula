/// Length of each prepared minimum-phase DTF at 48 kHz.
pub const TAPS: usize = 128;
#[derive(Clone, Copy, Debug)]
pub struct Kernel {
    pub ears: [[f32; TAPS]; 2],
    /// Propagation delay in samples, right minus left.
    pub itd: f32,
}

impl Default for Kernel {
    fn default() -> Self {
        Self {
            ears: [[0.; TAPS]; 2],
            itd: 0.,
        }
    }
}

impl Kernel {
    /// Symmetric reference shared by direct rendering and offline HOA fitting.
    /// HOA order affects the decoder, never the target transfer function.
    pub fn synthetic(az: f32, el: f32, radius: f32, _order: Option<u8>) -> Self {
        let mut h = Self::default();
        h.set_synthetic(az, el, radius);
        h
    }

    pub(super) fn set_synthetic(&mut self, az: f32, el: f32, radius: f32) {
        use std::f32::consts::FRAC_1_SQRT_2 as GAIN;
        // Round the residual sin(π) and cos(π/2) of exact median directions to zero.
        let side = az.sin() * el.cos();
        let side = if side.abs() <= f32::EPSILON { 0. } else { side };
        let shade = 0.25 * side;
        let common = 0.04 * el.sin() + 0.025 * az.cos() * el.cos();
        // The two shelves already contribute 2*shade/GAIN samples of
        // differential group delay at DC. Count that part only once.
        self.itd = crate::SAMPLE_RATE_HZ as f32 * 3. * radius * side / 343. - 2. * shade / GAIN;
        // H(z) = GAIN + s(1 - z^-1). Only the lateral term is antisymmetric.
        // Both ears retain identical DC gain, even at ±90° azimuth.
        for (ear, s) in self.ears.iter_mut().zip([common + shade, common - shade]) {
            ear[0] = GAIN + s;
            ear[1] = -s;
            ear[2..].fill(0.);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI};

    #[test]
    fn median_and_polar_responses_are_diotic() {
        for order in [None, Some(3), Some(4)] {
            for (az, el) in [
                (0., 0.),
                (PI, -0.4),
                (-PI, 0.7),
                (1., FRAC_PI_2),
                (-2., -FRAC_PI_2),
            ] {
                let h = Kernel::synthetic(az, el, 0.0875, order);
                assert_eq!(h.itd, 0.);
                assert_eq!(h.ears[0], h.ears[1]);
            }
        }
    }

    #[test]
    fn lateral_shadow_preserves_dc_and_mirrors_the_entire_impulse_response() {
        for order in [None, Some(3), Some(4)] {
            for (az, el) in [(0.4, 0.7), (FRAC_PI_2, 0.), (2.9, -0.4)] {
                let left = Kernel::synthetic(az, el, 0.0875, order);
                let right = Kernel::synthetic(-az, el, 0.0875, order);
                assert!(left.itd > 0.);
                assert_eq!(left.itd, -right.itd);
                assert_eq!(left.ears, [right.ears[1], right.ears[0]]);
                for ear in left.ears {
                    assert!((ear.iter().sum::<f32>() - FRAC_1_SQRT_2).abs() <= f32::EPSILON);
                }
                let nyquist = |ear: &[f32]| (ear[0] - ear[1]).abs();
                assert!(nyquist(&left.ears[0]) > nyquist(&left.ears[1]));
            }
        }
    }

    #[test]
    fn direct_and_hoa_fit_share_the_same_reference_and_count_shelf_delay_once() {
        for az in [-FRAC_PI_2, -0.7, 0.3, 1.8] {
            for radius in [0.07, 0.0875, 0.11] {
                let h = Kernel::synthetic(az, -0.37, radius, None);
                for order in [3, 4] {
                    let fit = Kernel::synthetic(az, -0.37, radius, Some(order));
                    assert_eq!(h.itd, fit.itd);
                    assert_eq!(h.ears, fit.ears);
                }
                let [left, right] = h.ears.map(|ir| {
                    assert!(ir[2..].iter().all(|&x| x == 0.));
                    ir[1] / (ir[0] + ir[1])
                });
                let expected = 48000. * 3. * radius * az.sin() * (-0.37_f32).cos() / 343.;
                assert!((h.itd + right - left - expected).abs() < 1e-5);
            }
        }
    }
}
