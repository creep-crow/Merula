//! Independent G5 reference for finite 48 kHz impulse responses. Accumulate
//! weighted time-domain autocorrelations, without the renderer's FFT grid.
use std::f64::consts::PI;

#[derive(Default)]
pub struct DiffusePower(Vec<f64>);

impl DiffusePower {
    pub fn add(&mut self, taps: impl IntoIterator<Item = f32>, weight: f64) {
        assert!(weight.is_finite() && weight >= 0.);
        let mut h: Vec<_> = taps.into_iter().map(f64::from).collect();
        assert!(h.iter().all(|x| x.is_finite()));
        while h.last() == Some(&0.) {
            h.pop();
        }
        self.0.resize(self.0.len().max(h.len()), 0.);
        for (k, lag) in self.0.iter_mut().take(h.len()).enumerate() {
            *lag += weight * h.iter().zip(&h[k..]).map(|(a, b)| a * b).sum::<f64>();
        }
    }

    // A rectangular average of each cosine term gives the sinc factor.
    // Include the complete wings of the 2 kHz and 4 kHz bands.
    pub fn worst_erb_db(&self) -> f64 {
        let rate = |hz: f64| 21.4 * (1. + 0.00437 * hz).log10();
        let mut worst = 0_f64;
        for i in 0..=12 {
            let erb = rate(2000.) + (rate(4000.) - rate(2000.)) * f64::from(i) / 12.;
            let centre = (10_f64.powf(erb / 21.4) - 1.) / 0.00437;
            let width = 24.7 * (1. + 0.00437 * centre);
            let mut mean = self.0[0];
            for (k, lag) in self.0.iter().enumerate().skip(1) {
                let t = PI * k as f64 / 48_000.;
                let x = t * width;
                mean += 2. * lag * (2. * t * centre).cos() * x.sin() / x;
            }
            assert!(mean.is_finite() && mean > 0.);
            worst = worst.max(10. * mean.log10().abs());
        }
        worst
    }
}
