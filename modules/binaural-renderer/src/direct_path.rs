use crate::hrtf::{Kernel, TAPS};
const LEN: usize = 128;
/// Delay at the listener's head center, in samples. Even the maximum SOFA
/// half-ITD (64 * 0.110 / 0.0875 / 2) leaves room for the cubic stencil.
pub const REFERENCE_DELAY: usize = 48;
const _: () = assert!(TAPS.is_power_of_two() && LEN.is_power_of_two() && TAPS <= LEN);
#[derive(Clone)]
pub(crate) struct Voice {
    primed: bool,
    ring: [f32; 2 * LEN],
    delayed: [[f32; 2 * TAPS]; 2],
    pos: usize,
    last: Kernel,
    taps: usize,
    pub remaining: usize,
}
impl Default for Voice {
    fn default() -> Self {
        Self {
            primed: false,
            ring: [0.; 2 * LEN],
            delayed: [[0.; 2 * TAPS]; 2],
            pos: 0,
            last: Kernel::default(),
            taps: 2,
            remaining: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct CubicWeights {
    n: usize,
    /// Lagrange weights ordered `[w_e, w_c, w_b, w_a]` to match contiguous
    /// mirrored ring samples `ring[base..base + 4]` where `base = pos + LEN - n - 2`.
    w: [f32; 4],
}

#[inline]
fn cubic_weights(d: f32) -> CubicWeights {
    let n = d as usize;
    let t = d - n as f32;
    let tm1 = t - 1.;
    let tm2 = t - 2.;
    let tp1 = t + 1.;
    let t_tm1 = t * tm1;
    let w_a = -t_tm1 * tm2 * (1. / 6.);
    let w_b = tp1 * tm1 * tm2 * 0.5;
    let w_c = -tp1 * (t * tm2) * 0.5;
    let w_e = t_tm1 * tp1 * (1. / 6.);
    CubicWeights {
        n,
        w: [w_e, w_c, w_b, w_a],
    }
}

#[inline]
fn sample_cubic(ring: &[f32; 2 * LEN], pos: usize, c: CubicWeights) -> f32 {
    let pos = pos & (LEN - 1);
    if (1..=LEN - 3).contains(&c.n) {
        let base = pos + LEN - c.n - 2;
        let s = &ring[base..base + 4];
        c.w[0] * s[0] + c.w[1] * s[1] + c.w[2] * s[2] + c.w[3] * s[3]
    } else {
        let at = |j: usize| ring[pos.wrapping_sub(j) & (LEN - 1)];
        c.w[0] * at(c.n + 2)
            + c.w[1] * at(c.n + 1)
            + c.w[2] * at(c.n)
            + c.w[3] * at(c.n.wrapping_sub(1))
    }
}

#[inline]
pub(crate) fn fractional(ring: &[f32; 2 * LEN], pos: usize, d: f32) -> f32 {
    sample_cubic(ring, pos, cubic_weights(d))
}

#[inline]
fn dot(a: &[f32], x: &[f32]) -> f32 {
    assert_eq!(a.len(), x.len());
    if a.len() == 2 {
        return a[0] * x[0] + a[1] * x[1];
    }
    let (a_chunks, a_rem) = a.as_chunks::<4>();
    let (x_chunks, x_rem) = x.as_chunks::<4>();
    let mut acc = [0.0f32; 4];
    for (ac, xc) in a_chunks.iter().zip(x_chunks) {
        for lane in 0..4 {
            acc[lane] += ac[lane] * xc[lane];
        }
    }
    let mut sum = (acc[0] + acc[1]) + (acc[2] + acc[3]);
    for (&ca, &cx) in a_rem.iter().zip(x_rem) {
        sum += ca * cx;
    }
    sum
}

#[inline]
fn dot_pair(a: &[f32], b: &[f32], x: &[f32]) -> (f32, f32) {
    assert!(a.len() == x.len() && b.len() == x.len());
    if a.len() == 2 {
        return (a[0] * x[0] + a[1] * x[1], b[0] * x[0] + b[1] * x[1]);
    }
    let (a_chunks, a_rem) = a.as_chunks::<4>();
    let (b_chunks, b_rem) = b.as_chunks::<4>();
    let (x_chunks, x_rem) = x.as_chunks::<4>();
    let mut acc_a = [0.0f32; 4];
    let mut acc_b = [0.0f32; 4];
    for ((ac, bc), xc) in a_chunks.iter().zip(b_chunks).zip(x_chunks) {
        for lane in 0..4 {
            acc_a[lane] += ac[lane] * xc[lane];
            acc_b[lane] += bc[lane] * xc[lane];
        }
    }
    let mut sum_a = (acc_a[0] + acc_a[1]) + (acc_a[2] + acc_a[3]);
    let mut sum_b = (acc_b[0] + acc_b[1]) + (acc_b[2] + acc_b[3]);
    for ((&ca, &cb), &cx) in a_rem.iter().zip(b_rem).zip(x_rem) {
        sum_a += ca * cx;
        sum_b += cb * cx;
    }
    (sum_a, sum_b)
}

impl Voice {
    fn reset(&mut self) {
        self.primed = false;
        self.ring.fill(0.);
        self.delayed[0].fill(0.);
        self.delayed[1].fill(0.);
        self.pos = 0;
        self.last = Kernel::default();
        self.taps = 2;
        self.remaining = 0;
    }

    pub fn render(
        &mut self,
        input: &[f32],
        gain: f32,
        target: Kernel,
        taps: usize,
        out: &mut [[f32; 2]],
    ) {
        if out.is_empty() {
            return;
        }
        if !self.primed {
            self.last = target;
            self.primed = true;
        }
        let length = taps.max(self.taps).min(TAPS);
        let itd_static = target.itd == self.last.itd;
        let ear_static = [
            target.ears[0][..length] == self.last.ears[0][..length],
            target.ears[1][..length] == self.last.ears[1][..length],
        ];

        if itd_static && ear_static[0] && ear_static[1] {
            let c0 = cubic_weights(REFERENCE_DELAY as f32 - target.itd * 0.5);
            let c1 = cubic_weights(REFERENCE_DELAY as f32 + target.itd * 0.5);
            let mut rev = [[0.0f32; TAPS]; 2];
            for (ear_rev, ear_src) in rev.iter_mut().zip(&target.ears) {
                ear_rev[..length].copy_from_slice(&ear_src[..length]);
                ear_rev[..length].reverse();
            }
            let rev0 = &rev[0][..length];
            let rev1 = &rev[1][..length];
            let mut pos = self.pos;
            for (i, dst) in out.iter_mut().enumerate() {
                let sample = input.get(i).copied().unwrap_or(0.) * gain;
                self.ring[pos] = sample;
                self.ring[pos + LEN] = sample;

                let dpos = pos & (TAPS - 1);
                let d0 = sample_cubic(&self.ring, pos, c0);
                let d1 = sample_cubic(&self.ring, pos, c1);
                self.delayed[0][dpos] = d0;
                self.delayed[0][dpos + TAPS] = d0;
                self.delayed[1][dpos] = d1;
                self.delayed[1][dpos + TAPS] = d1;

                let start = dpos + TAPS + 1 - length;
                let end = start + length;
                dst[0] += dot(rev0, &self.delayed[0][start..end]);
                dst[1] += dot(rev1, &self.delayed[1][start..end]);

                pos = (pos + 1) & (LEN - 1);
            }
            self.pos = pos;
        } else {
            let inv = 1. / out.len() as f32;
            let static_cubic = itd_static.then(|| {
                [
                    cubic_weights(REFERENCE_DELAY as f32 - target.itd * 0.5),
                    cubic_weights(REFERENCE_DELAY as f32 + target.itd * 0.5),
                ]
            });
            let mut rev_last = [[0.0f32; TAPS]; 2];
            let mut rev_step = [[0.0f32; TAPS]; 2];
            for ear in 0..2 {
                for k in 0..length {
                    let j = length - 1 - k;
                    let last = self.last.ears[ear][j];
                    rev_last[ear][k] = last;
                    rev_step[ear][k] = (target.ears[ear][j] - last) * inv;
                }
            }
            let mut pos = self.pos;
            for (i, dst) in out.iter_mut().enumerate() {
                let sample = input.get(i).copied().unwrap_or(0.) * gain;
                self.ring[pos] = sample;
                self.ring[pos + LEN] = sample;

                let step_index = (i + 1) as f32;
                let delayed_pair = if let Some(cubic) = static_cubic {
                    [
                        sample_cubic(&self.ring, pos, cubic[0]),
                        sample_cubic(&self.ring, pos, cubic[1]),
                    ]
                } else {
                    let itd = self.last.itd + (target.itd - self.last.itd) * (step_index * inv);
                    // Both delays move continuously across the median plane.
                    [
                        fractional(&self.ring, pos, REFERENCE_DELAY as f32 - itd * 0.5),
                        fractional(&self.ring, pos, REFERENCE_DELAY as f32 + itd * 0.5),
                    ]
                };

                let dpos = pos & (TAPS - 1);
                let start = dpos + TAPS + 1 - length;
                let end = start + length;
                for ear in 0..2 {
                    // Delay the input once per ear. Earlier FIR inputs keep the
                    // propagation delay they had when they reached this ear.
                    let delayed = delayed_pair[ear];
                    let history = &mut self.delayed[ear];
                    history[dpos] = delayed;
                    history[dpos + TAPS] = delayed;
                    let slice = &history[start..end];
                    if ear_static[ear] {
                        dst[ear] += dot(&rev_last[ear][..length], slice);
                    } else {
                        let (base, delta) =
                            dot_pair(&rev_last[ear][..length], &rev_step[ear][..length], slice);
                        dst[ear] += base + step_index * delta;
                    }
                }
                pos = (pos + 1) & (LEN - 1);
            }
            self.pos = pos;
        }
        self.last = target;
        self.taps = taps;
    }
    pub fn drain(&mut self, out: &mut [[f32; 2]]) {
        if self.remaining == 0 || out.is_empty() {
            return;
        }
        let n = self.remaining.min(out.len());
        self.render(&[], 0., self.last, self.taps, &mut out[..n]);
        self.remaining -= n;
        if self.remaining == 0 {
            self.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct ScalarVoice {
        primed: bool,
        ring: [f32; LEN],
        delayed: [[f32; TAPS]; 2],
        pos: usize,
        last: Kernel,
        taps: usize,
    }

    impl Default for ScalarVoice {
        fn default() -> Self {
            Self {
                primed: false,
                ring: [0.; LEN],
                delayed: [[0.; TAPS]; 2],
                pos: 0,
                last: Kernel::default(),
                taps: 2,
            }
        }
    }

    fn scalar_fractional(ring: &[f32; LEN], pos: usize, d: f32) -> f32 {
        let n = d as usize;
        let t = d - n as f32;
        let at = |j: usize| ring[pos.wrapping_sub(j) & (LEN - 1)];
        let a = at(n.wrapping_sub(1));
        let b = at(n);
        let c = at(n + 1);
        let e = at(n + 2);
        b + t
            * ((c - b)
                + (t - 1.) * ((e - 3. * c + 3. * b - a) * (t + 1.) / 6. + (c - 2. * b + a) / 2.))
    }

    impl ScalarVoice {
        fn render(
            &mut self,
            input: &[f32],
            gain: f32,
            target: Kernel,
            taps: usize,
            out: &mut [[f32; 2]],
        ) {
            if out.is_empty() {
                return;
            }
            if !self.primed {
                self.last = target;
                self.primed = true;
            }
            let inv = 1. / out.len() as f32;
            let mut cur = self.last;
            let length = taps.max(self.taps).min(TAPS);
            let mut step = target;
            for (s, p) in step
                .ears
                .iter_mut()
                .flatten()
                .zip(self.last.ears.iter().flatten())
            {
                *s = (*s - p) * inv;
            }
            for (i, dst) in out.iter_mut().enumerate() {
                self.ring[self.pos] = input.get(i).copied().unwrap_or(0.) * gain;
                let itd = self.last.itd + (target.itd - self.last.itd) * ((i + 1) as f32 * inv);
                for (ear, ((dst, k), delta)) in dst
                    .iter_mut()
                    .zip(cur.ears.iter_mut())
                    .zip(step.ears.iter())
                    .enumerate()
                {
                    let delay =
                        REFERENCE_DELAY as f32 + if ear == 0 { -itd * 0.5 } else { itd * 0.5 };
                    let history = &mut self.delayed[ear];
                    history[self.pos & (TAPS - 1)] = scalar_fractional(&self.ring, self.pos, delay);
                    let mut sum = 0.;
                    for (j, (tap, s)) in k[..length].iter_mut().zip(delta).enumerate() {
                        *tap += s;
                        sum += *tap * history[self.pos.wrapping_sub(j) & (TAPS - 1)];
                    }
                    *dst += sum;
                }
                self.pos = (self.pos + 1) & (LEN - 1);
            }
            self.last = target;
            self.taps = taps;
        }
    }

    fn make_kernel(seed: f32, itd: f32, taps: usize) -> Kernel {
        let mut kernel = Kernel {
            itd,
            ..Kernel::default()
        };
        for (ear, coeffs) in kernel.ears.iter_mut().enumerate() {
            for (j, coeff) in coeffs[..taps].iter_mut().enumerate() {
                *coeff = ((j as f32 + 1.) * (0.19 + 0.07 * ear as f32) + seed).cos() / taps as f32;
            }
        }
        kernel
    }

    fn assert_close(actual: &[[f32; 2]], expected: &[[f32; 2]], tol: f32) {
        assert_eq!(actual.len(), expected.len());
        let mut max_err = 0.0f32;
        for (a, e) in actual.iter().zip(expected) {
            for ear in 0..2 {
                max_err = max_err.max((a[ear] - e[ear]).abs());
            }
        }
        assert!(max_err <= tol, "max_err {max_err} exceeded tolerance {tol}");
    }

    #[test]
    fn stationary_matches_scalar_reference_for_2_and_32_taps() {
        for taps in [2, TAPS] {
            let kernel = make_kernel(1.3, -17.35, taps);
            let pcm: [f32; 960] = std::array::from_fn(|i| (i as f32 * 0.17).sin());
            let mut fast = Voice::default();
            let mut scalar = ScalarVoice::default();
            let mut out_fast = [[0.; 2]; 960];
            let mut out_scalar = [[0.; 2]; 960];
            for ((inp, f), s) in pcm
                .chunks(240)
                .zip(out_fast.chunks_mut(240))
                .zip(out_scalar.chunks_mut(240))
            {
                fast.render(inp, 0.85, kernel, taps, f);
                scalar.render(inp, 0.85, kernel, taps, s);
            }
            assert!(out_fast.iter().flatten().any(|x| x.abs() > 0.1));
            assert_close(&out_fast, &out_scalar, 1e-6);
        }
    }

    #[test]
    fn moving_and_partial_stationary_match_scalar_reference() {
        let pcm: [f32; 480] = std::array::from_fn(|i| (i as f32 * 0.21).cos() * 0.8);
        let k0 = make_kernel(0.2, -12.4, TAPS);
        let mut k1_same_itd = make_kernel(1.7, -12.4, TAPS);
        k1_same_itd.ears[0] = k0.ears[0];
        let k2_moving = make_kernel(2.9, 14.8, TAPS);
        let k3_same_ears = Kernel {
            itd: -3.25,
            ears: k2_moving.ears,
        };

        let mut fast = Voice::default();
        let mut scalar = ScalarVoice::default();
        for (block_idx, kernel) in [k0, k1_same_itd, k2_moving, k3_same_ears]
            .into_iter()
            .enumerate()
        {
            let mut out_fast = [[0.05; 2]; 480];
            let mut out_scalar = [[0.05; 2]; 480];
            fast.render(&pcm, 0.9, kernel, TAPS, &mut out_fast);
            scalar.render(&pcm, 0.9, kernel, TAPS, &mut out_scalar);
            assert_close(&out_fast, &out_scalar, 5e-6);
            if block_idx > 0 {
                assert!(out_fast.iter().flatten().any(|x| (x - 0.05).abs() > 0.05));
            }
        }
    }

    #[test]
    fn tap_count_transitions_between_2_and_32_match_scalar_reference() {
        let pcm: [f32; 480] = std::array::from_fn(|i| (i as f32 * 0.13).sin());
        let synth_a = make_kernel(0.5, -5.2, 2);
        let sofa_a = make_kernel(1.1, 11.7, TAPS);
        let synth_b = make_kernel(2.3, 2.4, 2);
        let sofa_b = make_kernel(3.7, -19.6, TAPS);

        let mut fast = Voice::default();
        let mut scalar = ScalarVoice::default();
        for (kernel, taps) in [
            (synth_a, 2),
            (sofa_a, TAPS),
            (sofa_a, TAPS),
            (synth_b, 2),
            (synth_b, 2),
            (sofa_b, TAPS),
        ] {
            let mut out_fast = [[0.; 2]; 480];
            let mut out_scalar = [[0.; 2]; 480];
            fast.render(&pcm, 0.75, kernel, taps, &mut out_fast);
            scalar.render(&pcm, 0.75, kernel, taps, &mut out_scalar);
            assert_close(&out_fast, &out_scalar, 5e-6);
        }
    }

    #[test]
    fn fractional_extreme_delay_fallback_matches_scalar_and_never_panics() {
        let mut mirrored = [0.0f32; 2 * LEN];
        let mut plain = [0.0f32; LEN];
        for i in 0..LEN {
            let v = (i as f32 * 0.31).sin();
            plain[i] = v;
            mirrored[i] = v;
            mirrored[i + LEN] = v;
        }
        for pos in [0, 1, 63, LEN - 1] {
            for d in [
                -2.5,
                0.0,
                0.45,
                0.999,
                1.0,
                48.35,
                (LEN - 3) as f32 + 0.75,
                (LEN - 2) as f32,
                (LEN - 1) as f32 + 0.25,
                (LEN + 5) as f32,
            ] {
                let got = fractional(&mirrored, pos, d);
                let expected = scalar_fractional(&plain, pos, d);
                assert!(
                    (got - expected).abs() <= 1e-5,
                    "pos={pos} d={d}: got={got}, expected={expected}"
                );
            }
        }
    }

    #[test]
    fn late_impulse_survives_wrap_and_drains_exactly_once() {
        let mut kernel = Kernel {
            itd: 80.,
            ..Kernel::default()
        };
        kernel.ears[0][TAPS - 1] = 0.5;
        kernel.ears[1][TAPS - 1] = -1.;
        let mut voice = Voice::default();
        let mut pcm = [0.; LEN];
        pcm[LEN - 1] = 1.;
        let mut block = [[0.; 2]; LEN];
        voice.render(&pcm, 0.5, kernel, TAPS, &mut block);
        assert_eq!(block, [[0.; 2]; LEN]);
        voice.remaining = LEN;
        let mut tail = [[0.25; 2]; LEN + 13];
        voice.drain(&mut tail[..7]);
        assert_eq!(voice.remaining, LEN - 7);
        voice.drain(&mut tail[7..]);
        assert!(!voice.primed);
        assert_eq!(voice.remaining, 0);
        let mut expected = [[0.25; 2]; LEN + 13];
        expected[REFERENCE_DELAY - 40 + TAPS - 2][0] += 0.25;
        expected[REFERENCE_DELAY + 40 + TAPS - 2][1] -= 0.5;
        assert_eq!(tail, expected);
        voice.drain(&mut tail);
        assert_eq!(tail, expected);
    }

    #[test]
    fn fractional_delay_and_full_fir_are_independent_of_block_boundaries() {
        let mut kernel = Kernel {
            itd: -80.45,
            ..Kernel::default()
        };
        for (j, coeff) in kernel.ears.iter_mut().flatten().enumerate() {
            *coeff = (j as f32 * 0.07).cos() / TAPS as f32;
        }
        let pcm: [f32; 411] = std::array::from_fn(|i| (i as f32 * 0.23).sin());
        let mut whole = [[0.; 2]; 411];
        Voice::default().render(&pcm, 1., kernel, TAPS, &mut whole);
        let mut split = [[0.; 2]; 411];
        let mut voice = Voice::default();
        for (input, block) in pcm.chunks(19).zip(split.chunks_mut(19)) {
            voice.render(input, 1., kernel, TAPS, block);
        }
        assert!(whole.iter().flatten().any(|x| x.abs() > 0.1));
        assert_eq!(whole, split);
    }
}
