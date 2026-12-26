pub const TAPS: usize = 32;
#[derive(Clone, Copy, Default)]
pub(crate) struct Kernel {
    pub ears: [[f32; TAPS]; 2],
    pub itd: f32,
}

impl Kernel {
    pub fn synthetic(az: f32, el: f32, radius: f32, order: Option<u8>) -> Self {
        use std::f32::consts::FRAC_1_SQRT_2 as GAIN;
        // Round the residual sin(π) and cos(π/2) of exact median directions to zero.
        let side = az.sin() * el.cos();
        let side = if side.abs() <= f32::EPSILON { 0. } else { side };
        let shade = if side == 0. {
            0.
        } else {
            order.map_or(0.25 * side, |n| crate::hoa_bus::project(az, el, n))
        };
        let common = 0.04 * el.sin() + 0.025 * az.cos() * el.cos();
        let mut h = Self {
            // The two shelves already contribute 2*shade/GAIN samples of
            // differential group delay at DC. Count that part only once.
            itd: crate::SAMPLE_RATE_HZ as f32 * 3. * radius * side / 343. - 2. * shade / GAIN,
            ..Self::default()
        };
        // H(z) = GAIN + s(1 - z^-1). Only the lateral term is antisymmetric.
        // Both ears retain identical DC gain, even at ±90° azimuth.
        for (ear, s) in h.ears.iter_mut().zip([common + shade, common - shade]) {
            ear[0] = GAIN + s;
            ear[1] = -s;
        }
        h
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
}
