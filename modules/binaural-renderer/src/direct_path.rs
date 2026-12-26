use crate::hrtf::Kernel;
const LEN: usize = 128;
#[derive(Clone)]
pub(crate) struct Voice {
    pub key: Option<(u32, u64)>,
    pub seen: bool,
    pub direct: bool,
    ring: [f32; LEN],
    pos: usize,
    last: Kernel,
    taps: usize,
    pub remaining: usize,
}
impl Default for Voice {
    fn default() -> Self {
        Self {
            key: None,
            seen: false,
            direct: false,
            ring: [0.; LEN],
            pos: 0,
            last: Kernel::default(),
            taps: 2,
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
    pub fn render(
        &mut self,
        input: &[f32],
        gain: f32,
        target: Kernel,
        taps: usize,
        out: &mut [[f32; 2]],
    ) {
        if self.key.is_none() {
            self.last = target;
        }
        let inv = 1. / out.len() as f32;
        let mut cur = self.last;
        let length = taps.max(self.taps);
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
                let delay = 1. + (if ear == 0 { -itd } else { itd }).max(0.);
                for (j, (tap, s)) in k[..length].iter_mut().zip(delta).enumerate() {
                    *tap += s;
                    *dst += *tap * fractional(&self.ring, self.pos.wrapping_sub(j), delay);
                }
            }
            self.pos = (self.pos + 1) & (LEN - 1);
        }
        self.last = target;
        self.taps = taps;
    }
    pub fn drain(&mut self, out: &mut [[f32; 2]]) {
        self.render(&[], 0., self.last, self.taps, out);
        self.remaining = self.remaining.saturating_sub(out.len());
        if self.remaining == 0 {
            *self = Self::default();
        }
    }
}
