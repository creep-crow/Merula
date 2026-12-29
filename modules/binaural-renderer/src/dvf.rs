//! First-order distance variation for an isolated Path A voice at 48 kHz.
//!
//! S. Spagnol, E. Tavazzi & F. Avanzini, Applied Acoustics 115 (2017),
//! 61-73, doi:10.1016/j.apacoust.2016.08.015. The input has already passed
//! through the far-field HRTF, including its ITD. No propagation delay,
//! inverse-distance gain or cross-ear mixing is added here.

/// Additional frames to drain after the last nonzero direct-path sample.
/// Even the slowest pole decays by more than 260 dB within this interval.
pub(crate) const TAIL_FRAMES: usize = 1024;
const RAMP: usize = 240; // 5 ms, independent of callback size
const RATE: f64 = 48_000.0;

// Table 1, transposed from SAF v1.3.4 saf_utility_dvf.c.
// Copyright 2020-2021 Michael McCrea, Leo McCormack (ISC).
// See ../data/LICENSE-SAF-DVF.txt for source, permission and warranty terms.
// p11 p21 q11 q21 | p12 p22 q12 q22 | p13 p23 p33 q13 q23.
#[rustfmt::skip]
const TABLE: [[f64; 13]; 19] = [
    [12.97, -9.69, -1.14, 0.219, -4.39, 2.123, -0.55, -0.06, 0.457,   -0.67,   0.174,  -1.75,   0.699], // 0°
    [13.19, 234.2, 18.48,  -8.5, -4.31, -2.78,  0.59, -0.17, 0.455,   0.142,   -0.11,  -0.01,   -0.35], // 10°
    [12.13, -11.2, -1.25, 0.346, -4.18, 4.224, -1.01, -0.02, -0.87,  3404.0, -1699.0, 7354.0, -5350.0], // 20°
    [11.19, -9.03, -1.02, 0.336, -4.01, 3.039, -0.56, -0.32, 0.465,   -0.91,   0.437,  -2.18,   1.188], // 30°
    [ 9.91, -7.87, -0.83, 0.379, -3.87, -0.57, 0.665, -1.13, 0.494,   -0.67,   0.658,   -1.2,   0.256], // 40°
    [8.328, -7.42, -0.67, 0.421,  -4.1, -34.7, 11.39,  -8.3, 0.549,   -1.21,    2.02,  -1.59,   0.816], // 50°
    [6.493, -7.31,  -0.5, 0.423, -3.87, 3.271, -1.57, 0.637, 0.663,   -1.76,   6.815,  -1.23,   1.166], // 60°
    [4.455, -7.28, -0.32, 0.382, -5.02, 0.023, -0.87, 0.325, 0.691,   4.655,   0.614,  -0.89,    0.76], // 70°
    [2.274, -7.29, -0.11, 0.314, -6.72, -8.96,  0.37, -0.08, 3.507,   55.09,   589.3,  29.23,   59.51], // 80°
    [0.018, -7.48, -0.13,  0.24, -8.69, -58.4, 5.446, -1.19, -27.4, 10336.0, 16818.0, 1945.0,  1707.0], // 90°
    [-2.24, -8.04, 0.395, 0.177, -11.2, 11.47, -1.13, 0.103, 6.371,   1.735,   -9.39,  -0.06,   -1.12], // 100°
    [-4.43, -9.23, 0.699, 0.132, -12.1, 8.716, -0.63, -0.12, 7.032,   40.88,   -44.1,  5.635,   -6.18], // 110°
    [-6.49, -11.6, 1.084, 0.113, -11.1,  21.8, -2.01, 0.098, 7.092,   23.86,   -23.6,  3.308,   -3.39], // 120°
    [-8.34, -17.4, 1.757, 0.142, -11.1,  1.91,  0.15,  -0.4, 7.463,   102.8,   -92.3,  13.88,   -12.7], // 130°
    [-9.93, -48.4, 4.764, 0.462, -9.72, -0.04, 0.243, -0.41, 7.453,   -6.14,   -1.81,  -0.88,   -0.19], // 140°
    [-11.3, 9.149, -0.64, -0.14, -8.42, -0.66, 0.147, -0.34, 8.101,   -18.1,   10.54,  -2.23,   1.295], // 150°
    [-12.2, 1.905, 0.109, -0.08, -7.44, 0.395, -0.18, -0.18, 8.702,   -9.05,   0.532,  -0.96,   -0.02], // 160°
    [-12.8, -0.75, 0.386, -0.06, -6.78, 2.662, -0.67,  0.05, 8.925,   -9.03,   0.285,   -0.9,   -0.08], // 170°
    [-13.0, -1.32,  0.45, -0.05, -6.58, 3.387, -0.84, 0.131, 9.317,   -6.89,   -2.08,  -0.57,    -0.4], // 180°
];

// Eqs. 8, 13, 14. DC gain in dB, high shelf relative to DC in dB,
// and dimensionless corner frequency. Evaluate before angular interpolation.
fn parameters(index: usize, r: f64) -> [f64; 3] {
    let [a, b, c, d, e, f, g, h, i, j, k, l, m] = TABLE[index];
    let r2 = r * r;
    let tilt = if index == 12 {
        // At 120° the rounded denominator is (r - 1.96)(r - 0.05).
        // The numerator is -11.1(r - 1.96) + 0.044. Remove this rounding
        // residue and cancel the common factor, including at exactly 1.96.
        e / (r - 0.05)
    } else {
        (e * r + f) / (r2 + g * r + h)
    };
    [
        (a * r + b) / (r2 + c * r + d),
        tilt,
        (i * r2 + j * r + k) / (r2 + l * r + m),
    ]
}

struct Design {
    dc: f64,
    ratio: f64,
    warp: f64,
}

impl Design {
    fn new(angle: f64, r: f64, radius: f64, wet: f64) -> Self {
        let i = (angle as usize).min(17);
        let t = angle - i as f64;
        let a = parameters(i, r);
        let b = parameters(i + 1, r);
        let [dc, tilt, corner]: [f64; 3] = std::array::from_fn(|j| a[j] + t * (b[j] - a[j]));
        let ratio = 10f64.powf(tilt * wet / 20.);
        // SAF's frequency normalization and head-size correction, evaluated
        // at the user's radius. The two pi factors cancel in the prewarp.
        // SAF tabulates the corner in units of c/(2*pi*a0). After prewarping,
        // a rigid sphere contributes a single 1/a_head factor. Keeping a0 in
        // the numerator here would make the correction fall as a^-2.
        let warp = ratio * (corner * 343. / (2. * radius * RATE)).tan();
        Self {
            dc: 10f64.powf(dc * wet / 20.),
            ratio,
            warp,
        }
    }

    fn slope(&self) -> f64 {
        (1. - self.ratio) / self.warp
    }

    fn shape(&self) -> f64 {
        (1. - self.ratio) / self.ratio.sqrt()
    }

    fn shelf(&self, inv_limit: f64) -> Shelf {
        // Raise the corner only as needed. Both gain asymptotes of
        // the fit are preserved. k = (1 + a1)/2 in the bilinear form.
        let w = self.warp.max((1. - self.ratio) * inv_limit);
        Shelf {
            k: (w / (1. + w)).clamp(1. / 64., 0.5) as f32,
            high: (self.dc * self.ratio) as f32,
            span: (self.dc * (1. - self.ratio)) as f32,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Shelf {
    k: f32,
    high: f32,
    span: f32,
}

const DRY: Shelf = Shelf {
    k: 0.125,
    high: 1.,
    span: 0.,
};

impl Shelf {
    fn interpolate(self, target: Self, t: f32) -> Self {
        Self {
            k: self.k + t * (target.k - self.k),
            high: self.high + t * (target.high - self.high),
            span: self.span + t * (target.span - self.span),
        }
    }

    fn apply(self, sample: f32, memory: &mut f32) -> f32 {
        // Trapezoidal one-pole low pass. Its state is an input-level
        // quantity, so changing gain or pole cannot release stored gain.
        // The state multiplier 1 - 2k stays in [0, 31/32] during ramps.
        let change = self.k * (sample - *memory);
        let low = *memory + change;
        let next = low + change;
        *memory = crate::flush_pcm(next, crate::STATE_FLOOR.to_bits());
        self.high * sample + self.span * low
    }
}

fn design(side: f32, distance_m: f32, radius_m: f32, enabled: bool) -> [Shelf; 2] {
    if !enabled
        || !(0.0..1.0).contains(&distance_m)
        || !side.is_finite()
        || !(0.070..=0.110).contains(&radius_m)
    {
        return [DRY; 2];
    }
    let distance = f64::from(distance_m);
    let radius = f64::from(radius_m);
    let rho = (distance / radius).max(1.);
    // A C1 knee avoids the near-surface singularities of the rounded fit
    // and limits even a source at the ear to less than 13 dB DC boost.
    let r = if rho < 2. {
        1.5 + 0.5 * (rho - 1.).powi(2)
    } else {
        rho
    };
    let t = ((1. - distance) * 5.).min(1.);
    let wet = t * t * (3. - 2. * t); // smooth in dB from 0.8 m to 1 m
    // Left positive. Angle is measured from the ipsilateral ear in
    // units of ten degrees. Reflecting one pair makes mirroring exact.
    let angle = f64::from(side.abs().min(1.)).acos() * (18. / std::f64::consts::PI);
    let near = Design::new(angle, r, radius, wet);
    let far = Design::new(18. - angle, r, radius, wet);

    // The unmodified shelves can shift a lateral ITD by >100 us.
    // For x = tan(omega/2) the phase lag has tangent A*x/(1+(A*x/S)^2)
    // where A = slope() and S = shape(). Limit the DC slope difference
    // and the peak difference per x for equal slopes, A*|Sn-Sf|/(Sn+Sf).
    // Reserve part of the 20 us budget for the upstream HRTF and delay.
    let budget = 2. * RATE * 12e-6;
    let sn = near.shape();
    let sf = far.shape();
    let inv_limit = (near.slope().min(far.slope()) + budget)
        .recip()
        .max((sn - sf).abs() / (budget * (sn + sf).max(f64::EPSILON)));
    let pair = [near.shelf(inv_limit), far.shelf(inv_limit)];
    if side < 0. { [pair[1], pair[0]] } else { pair }
}

/// One instance per direct voice. Assign Default on generation changes.
#[derive(Clone, Copy)]
pub(crate) struct Dvf {
    memory: [f32; 2],
    current: [Shelf; 2],
    start: [Shelf; 2],
    target: [Shelf; 2],
    left: usize,
    quiet: usize,
    initialized: bool,
}

impl Default for Dvf {
    fn default() -> Self {
        Self {
            memory: [0.; 2],
            current: [DRY; 2],
            start: [DRY; 2],
            target: [DRY; 2],
            left: 0,
            quiet: 0,
            initialized: false,
        }
    }
}

impl Dvf {
    pub(crate) fn process(
        &mut self,
        stereo: &mut [[f32; 2]],
        side: f32,
        distance_m: f32,
        radius_m: f32,
        enabled: bool,
    ) {
        if stereo.is_empty() {
            return;
        }
        let target = design(side, distance_m, radius_m, enabled);
        if !self.initialized {
            self.current = target;
            self.target = target;
            self.initialized = true;
        } else if target != self.target {
            self.start = self.current;
            self.target = target;
            self.left = RAMP;
        }
        self.drain(stereo);
    }

    /// Upper bound after the last input, including any ongoing bypass ramp.
    pub(crate) fn tail_frames(&self) -> usize {
        if self.target == [DRY; 2] {
            self.left
        } else {
            TAIL_FRAMES
        }
    }

    /// Process the upstream FIR tail in place, then its zero padding, using
    /// the previous command. A split drain advances any pending ramp once.
    pub(crate) fn drain(&mut self, frames: &mut [[f32; 2]]) {
        if self.tail_frames() == 0 {
            return;
        }
        let mut memory = self.memory;
        let mut current = self.current;
        let mut quiet = self.quiet;
        for frame in frames {
            if self.left > 0 {
                self.left -= 1;
                if self.left == 0 {
                    current = self.target;
                    if current == [DRY; 2] {
                        memory = [0.; 2];
                        quiet = 0;
                        break;
                    }
                } else {
                    let t = (RAMP - self.left) as f32 * (1. / RAMP as f32);
                    current = std::array::from_fn(|i| self.start[i].interpolate(self.target[i], t));
                }
            }
            if *frame == [0.; 2] {
                if quiet == TAIL_FRAMES {
                    continue;
                }
                quiet += 1;
            } else {
                quiet = 0;
            }
            for (ear, sample) in frame.iter_mut().enumerate() {
                *sample = current[ear].apply(*sample, &mut memory[ear]);
            }
            if quiet == TAIL_FRAMES {
                memory = [0.; 2];
            }
        }
        self.memory = memory;
        self.current = current;
        self.quiet = quiet;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn impulse(side: f32, distance: f32, radius: f32) -> [[f32; 2]; TAIL_FRAMES + 1] {
        let mut ir = [[0.; 2]; TAIL_FRAMES + 1];
        ir[0] = [1.; 2];
        Dvf::default().process(&mut ir, side, distance, radius, true);
        ir
    }

    // Direct DFT of the rendered impulse, independent of the shelf equations.
    fn response(ir: &[[f32; 2]], hz: f64) -> [[f64; 2]; 2] {
        let mut sums = [[0.; 2]; 2];
        for (n, frame) in ir.iter().enumerate() {
            let (s, c) = (-TAU * hz * n as f64 / 48_000.).sin_cos();
            for (sum, x) in sums.iter_mut().zip(frame) {
                sum[0] += f64::from(*x) * c;
                sum[1] += f64::from(*x) * s;
            }
        }
        sums.map(|[re, im]| [20. * re.hypot(im).log10(), im.atan2(re)])
    }

    #[test]
    fn matches_independent_saf_shelves_and_lateral_asymptotes() {
        // SAF v1.3.4 calcDVFCoeffs at 48 kHz, r = 4, angles 75° / 105°.
        // Neither ear needs an ITD correction. Compare against direct form.
        let a = 0.0875;
        let ir = impulse(75f32.to_radians().cos(), 4. * a, a);
        for (ear, [b0, b1, a1]) in [
            [0.869370162, -0.670611680, -0.810314834],
            [0.662991405, -0.381014138, -0.676597238],
        ]
        .into_iter()
        .enumerate()
        {
            let mut y = 0.;
            let mut residual = 0.;
            println!("DVF_COEFF ear={ear} frame0={:?} frame1={:?}", ir[0], ir[1]);
            for (n, frame) in ir.iter().enumerate() {
                y = match n {
                    0 => b0,
                    1 => b1,
                    _ => 0.,
                } - a1 * y;
                residual += (f64::from(frame[ear]) - y).powi(2);
            }
            assert!(residual < 1e-11, "ear {ear}, error energy {residual}");
        }
        // At 0° / 180° the near-ear corner must move to protect ITD.
        // Independent SAF gains at both ends must still be retained.
        for (r, dc, nyquist) in [
            (2., [8.38061, -5.63299], [6.03660, -9.62034]),
            (4., [3.61868, -3.00394], [2.49516, -4.79965]),
            (8., [1.70729, -1.55914], [1.15309, -2.41704]),
        ] {
            let ir = impulse(1., r * a, a);
            for (hz, expected) in [(0., dc), (24_000., nyquist)] {
                for ([db, _], reference) in response(&ir, hz).into_iter().zip(expected) {
                    assert!((db - reference).abs() < 0.0001, "{r} {hz} {db}");
                }
            }
        }
    }

    #[test]
    fn near_field_ild_tracks_distance_radius_and_ear_without_crossfeed() {
        let ild = |d, a| {
            let [[l, _], [r, _]] = response(&impulse(1., d, a), 31.5);
            l - r
        };
        let near = ild(0.2, 0.0875);
        let mid = ild(0.5, 0.0875);
        let far = ild(0.8, 0.0875);
        assert!((11.9..12.1).contains(&near) && (4.5..4.7).contains(&mid));
        assert!(far > 2.5 && far < mid && ild(1., 0.0875) == 0.);
        assert!(ild(0.2, 0.070) < near && near < ild(0.2, 0.110));
        let left = impulse(0.72, 0.24, 0.1);
        let right = impulse(-0.72, 0.24, 0.1);
        for ([l, r], mirrored) in left.into_iter().zip(right) {
            assert_eq!(mirrored, [r, l]);
        }
        assert!(impulse(0., 0.15, 0.1).iter().all(|[l, r]| l == r));
        let mut one = [[0.; 2]; 64];
        one[0][0] = 1.;
        Dvf::default().process(&mut one, 1., 0.2, 0.1, true);
        assert!(one[0][0] > 1. && one.iter().all(|frame| frame[1] == 0.));
    }

    #[test]
    fn phase_delay_changes_stay_within_the_dvf_share_of_the_itd_budget() {
        let mut worst: f64 = 0.;
        for radius in [0.070, 0.0875, 0.110] {
            for distance in [0., 0.13, 0.18, 0.22, 0.35, 0.5, 0.8, 0.91, 0.99] {
                for angle in (0..=90).step_by(5) {
                    let ir = impulse((angle as f32).to_radians().cos(), distance, radius);
                    for hz in [31.5, 40., 50., 63., 100., 125., 250., 500., 1000., 1500.] {
                        let [[_, l], [_, r]] = response(&ir, hz);
                        let us = (l - r).abs() * 1e6 / (TAU * hz);
                        assert!(
                            us < 12.1,
                            "{angle}° {distance} m {radius} m {hz} Hz {us} us"
                        );
                        worst = worst.max(us);
                    }
                }
            }
        }
        assert!(worst > 1.); // a scalar gain would have no shelf phase at all
    }

    #[test]
    fn valid_poles_and_gain_even_at_the_surface_and_rounded_table_pole() {
        for radius in [0.070, 0.0875, 0.110] {
            for mm in 0..=1000 {
                for deg in (0..=90).step_by(2) {
                    let side = (deg as f32).to_radians().cos();
                    for s in design(side, mm as f32 * 0.001, radius, true) {
                        assert!((1. / 64. ..=0.5).contains(&s.k));
                        assert!(s.high > 0. && s.span >= 0. && s.high + s.span < 4.467);
                    }
                }
            }
        }
        let mid = parameters(12, 1.96)[1];
        assert!((-5.9..-5.7).contains(&mid));
        for r in [1.96 - 1e-7, 1.96 + 1e-7] {
            assert!((parameters(12, r)[1] - mid).abs() < 1e-6);
        }
        // The fade to unity also applies to newly assigned voices.
        assert!((impulse(1., 0.9999, 0.11)[0][0] - 1.).abs() < 1e-6);
    }

    #[test]
    fn motion_and_reversing_bypass_ramps_are_continuous_even_in_single_frames() {
        let mut single = Dvf::default();
        let mut block = Dvf::default();
        let mut prior = [1.; 2];
        for (n, side, distance, radius, enabled) in [
            (1, 1., 0.2, 0.0875, false),
            (111, 1., 0.2, 0.0875, true),
            (23, 1., 0.2, 0.0875, false),
            (390, -1., 0.18, 0.11, true),
            (310, 0.82, 0.2, 0.07, true),
            (300, 0.82, 1., 0.07, true),
        ] {
            let mut whole = [[1.; 2]; 400];
            block.process(&mut whole[..n], side, distance, radius, enabled);
            for expected in &whole[..n] {
                let mut x = [[1.; 2]];
                single.process(&mut x, side, distance, radius, enabled);
                assert_eq!(&x[0], expected);
                for (value, old) in x[0].into_iter().zip(prior) {
                    assert!((value - old).abs() < 0.012, "{value} after {old}");
                }
                prior = x[0];
            }
            if n == 111 {
                assert!(prior[0] > 1.3 && prior[1] < 1.);
            }
        }
        assert_eq!(prior, [1.; 2]);
        assert_eq!(block.tail_frames(), 0);
        let mut dry = [[0.123, -0.312]; 8];
        block.process(&mut dry, 0.91, 0.1, 0.1, false);
        assert_eq!(dry, [[0.123, -0.312]; 8]);
    }

    #[test]
    fn drain_preserves_upstream_samples_and_reset_clears_the_tail() {
        let mut dvf = Dvf::default();
        dvf.process(&mut [[0.5, -0.25]; 30], 1., 0.2, 0.09, true);
        dvf.process(&mut [[0.; 2]; 17], -0.8, 0.35, 0.09, true);
        assert_eq!(dvf.tail_frames(), TAIL_FRAMES);
        let mut split = dvf;
        let mut tail = [[0.; 2]; TAIL_FRAMES + 100];
        tail[49] = [-1., 1.]; // last FIR sample is not at the start of drain
        let mut reference = tail;
        dvf.process(&mut reference, -0.8, 0.35, 0.09, true);
        for chunk in tail.chunks_mut(7) {
            split.drain(chunk);
        }
        assert_eq!(tail, reference);
        assert!(tail[0][0] > 0. && tail[50][0] < 0.);
        assert!(tail[50 + TAIL_FRAMES..].iter().all(|s| *s == [0.; 2]));
        split.process(&mut [[1.; 2]; 4], 0.8, 0.2, 0.0875, true);
        assert!(split.memory[0] > 0.);
        split = Dvf::default();
        let mut silence = [[0.; 2]; 64];
        split.process(&mut silence, 0.8, 0.2, 0.0875, true);
        assert_eq!(silence, [[0.; 2]; 64]);
    }
}
