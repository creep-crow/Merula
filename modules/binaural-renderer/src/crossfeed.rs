use crate::{CrossfeedConfig, direct_path::fractional};
#[derive(Default)]
pub(crate) struct Crossfeed {
    history: [f32; 32],
    pos: usize,
    low: f32,
}
impl Crossfeed {
    pub fn process(&mut self, stereo: &mut [[f32; 2]], cfg: &CrossfeedConfig) {
        let alpha = 1. - (-std::f32::consts::TAU * cfg.lowpass_hz / 48000.).exp();
        let feed = 10f32.powf(cfg.feed_db / 20.)
            * (cfg.angle_deg.to_radians().cos() / 30f32.to_radians().cos());
        let amount = feed / (1. + feed);
        // Only the difference signal is cross-fed. The sum is unchanged, even for mono.
        for [l, r] in stereo {
            self.low += alpha * (*l - *r - self.low);
            self.history[self.pos] = self.low;
            let delay = cfg.itd_us * 0.048;
            let x = if delay < 1. {
                self.low * (1. - delay) + self.history[(self.pos + 31) & 31] * delay
            } else {
                fractional(&self.history, self.pos, delay)
            };
            *l -= amount * x;
            *r += amount * x;
            self.pos = (self.pos + 1) & 31;
        }
    }
}
