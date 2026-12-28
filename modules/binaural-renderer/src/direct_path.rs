use crate::hrtf::{Kernel, TAPS};
const LEN: usize = 128;
/// Delay at the listener's head center, in samples. Even the maximum SOFA
/// half-ITD (64 * 0.110 / 0.0875 / 2) leaves room for the cubic stencil.
pub const REFERENCE_DELAY: usize = 48;
const _: () = assert!(TAPS.is_power_of_two() && LEN.is_power_of_two() && TAPS <= LEN);
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct LookupKey {
    az: u32,
    el: u32,
    head_radius_m: u32,
    used_sofa: bool,
    hoa_order: Option<u8>,
}
impl LookupKey {
    pub fn new(
        az: f32,
        el: f32,
        head_radius_m: f32,
        used_sofa: bool,
        hoa_order: Option<u8>,
    ) -> Self {
        Self {
            az: az.to_bits(),
            el: el.to_bits(),
            head_radius_m: head_radius_m.to_bits(),
            used_sofa,
            hoa_order,
        }
    }
}
#[derive(Clone)]
pub(crate) struct Voice {
    primed: bool,
    ring: [f32; LEN],
    delayed: [[f32; TAPS]; 2],
    pos: usize,
    last: Kernel,
    taps: usize,
    cache_key: Option<LookupKey>,
    #[cfg(test)]
    cache_hits: u64,
    pub remaining: usize,
}
impl Default for Voice {
    fn default() -> Self {
        Self {
            primed: false,
            ring: [0.; LEN],
            delayed: [[0.; TAPS]; 2],
            pos: 0,
            last: Kernel::default(),
            taps: 2,
            cache_key: None,
            #[cfg(test)]
            cache_hits: 0,
            remaining: 0,
        }
    }
}
pub(crate) fn fractional<const N: usize>(ring: &[f32; N], pos: usize, d: f32) -> f32 {
    let n = d as usize;
    let t = d - n as f32;
    let at = |j: usize| ring[pos.wrapping_sub(j) & (N - 1)];
    let a = at(n.wrapping_sub(1));
    let b = at(n);
    let c = at(n + 1);
    let e = at(n + 2);
    b + t
        * ((c - b) + (t - 1.) * ((e - 3. * c + 3. * b - a) * (t + 1.) / 6. + (c - 2. * b + a) / 2.))
}

impl Voice {
    pub(crate) fn cached_kernel(&mut self, key: LookupKey) -> Option<(Kernel, usize)> {
        if self.cache_key == Some(key) {
            #[cfg(test)]
            {
                self.cache_hits += 1;
            }
            Some((self.last, self.taps))
        } else {
            None
        }
    }
    pub(crate) fn set_cache_key(&mut self, key: LookupKey) {
        self.cache_key = Some(key);
    }
    #[cfg(test)]
    pub(crate) fn cache_hits(&self) -> u64 {
        self.cache_hits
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
                // Both delays move continuously across the median plane.
                let delay = REFERENCE_DELAY as f32 + if ear == 0 { -itd * 0.5 } else { itd * 0.5 };
                // Delay the input once per ear. Earlier FIR inputs keep the
                // propagation delay they had when they reached this ear.
                let history = &mut self.delayed[ear];
                history[self.pos & (TAPS - 1)] = fractional(&self.ring, self.pos, delay);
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
    pub fn drain(&mut self, out: &mut [[f32; 2]]) {
        if self.remaining == 0 || out.is_empty() {
            return;
        }
        let n = self.remaining.min(out.len());
        self.render(&[], 0., self.last, self.taps, &mut out[..n]);
        self.remaining -= n;
        if self.remaining == 0 {
            *self = Self::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
