//! K-weighting at 48 kHz. The LFE bypass is added after measurement.
#[derive(Default, Clone, Copy)]
struct Filter([f64; 2]);
impl Filter {
    fn step(&mut self, x: f64, b: [f64; 3], a: [f64; 2]) -> f64 {
        let y = b[0] * x + self.0[0];
        self.0[0] = b[1] * x - a[0] * y + self.0[1];
        self.0[1] = b[2] * x - a[1] * y;
        y
    }
}
#[derive(Default, Clone, Copy)]
pub(crate) struct Weight([[Filter; 2]; 2]);
impl Weight {
    pub fn energy(&mut self, x: [f32; 2]) -> f64 {
        let mut sum = 0.;
        for ([s, h], x) in self.0.iter_mut().zip(x) {
            let y = s.step(
                x.into(),
                [1.53512485958697, -2.69169618940638, 1.19839281085285],
                [-1.69065929318241, 0.73248077421585],
            );
            let v = h.step(y, [1., -2., 1.], [-1.99004745483398, 0.99007225036621]);
            sum += v * v;
        }
        sum
    }
}
/// 400 ms K-weighted windows, 75% overlap, absolute and relative gates.
pub fn integrated_lufs(stereo: &[[f32; 2]]) -> f64 {
    let mut f = Weight::default();
    let e: Vec<_> = stereo.iter().map(|x| f.energy(*x)).collect();
    let db = |p: f64| -0.691 + 10. * p.log10();
    let blocks: Vec<_> = e
        .windows(19200)
        .step_by(4800)
        .map(|s| s.iter().sum::<f64>() / 19200.)
        .filter(|p| db(*p) >= -70.)
        .collect();
    let mean = |threshold: f64| {
        let mut n = 0;
        let mut sum = 0.;
        for &p in &blocks {
            if p >= threshold {
                n += 1;
                sum += p;
            }
        }
        sum / n.max(1) as f64
    };
    db(mean(mean(0.) / 10.))
}
pub fn correlation(frames: &[[f32; 2]]) -> (f32, f32) {
    let (mut l, mut r, mut lr) = (0f64, 0f64, 0f64);
    for &[a, b] in frames {
        let (a, b) = (a as f64, b as f64);
        l += a * a;
        r += b * b;
        lr += a * b;
    }
    (
        (10. * ((l + 1e-24) / (r + 1e-24)).log10()) as f32,
        (lr / (l * r).sqrt().max(1e-24)) as f32,
    )
}
