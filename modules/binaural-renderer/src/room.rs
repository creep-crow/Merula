//! Phase 0 room preview. Discrete image taps and a short diffuse tail.
//! A measured room can instead be supplied by the host's partitioned convolver.
use crate::HybridSpatialConfig;
pub trait MeasuredRoom: Send {
    fn reset(&mut self);
    fn tail_frames(&self) -> usize;
    fn process(&mut self, stereo: &mut [[f32; 2]]);
}
pub(crate) struct Room {
    history: Vec<f32>,
    pos: usize,
    taps: Vec<(usize, usize, f32)>,
}
impl Room {
    pub fn new(config: &HybridSpatialConfig) -> Self {
        let mut r = Self {
            history: vec![0.; 65536],
            pos: 0,
            taps: Vec::with_capacity(262),
        };
        r.configure(config);
        r
    }
    pub fn configure(&mut self, c: &HybridSpatialConfig) {
        self.taps.clear();
        for (i, dim) in c.room_dims_m.iter().enumerate() {
            let d = (dim * 48000. / 343.).min(2300.) as usize;
            self.taps.push((d, d + 13 + i, 0.075));
            self.taps.push((d + 78 + i, d + 55, -0.06));
        }
        // Matched random signs and uniform interaural offsets approximate sinc coherence.
        let mut rng = 17u32;
        for i in 0..256 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let t = i as f32 / 256. * c.rt60_mid_s;
            let d = 2426 + (48000. * t) as usize + (rng % 43) as usize;
            let lag = ((rng >> 8) % 49) as usize;
            let gain = if rng >> 31 == 0 { 0.026 } else { -0.026 };
            self.taps
                .push((d, d + lag - 24, gain * 10f32.powf(-3. * t / c.rt60_mid_s)));
        }
    }
    pub fn reset(&mut self) {
        self.history.fill(0.);
        self.pos = 0;
    }
    pub fn tail(&self) -> usize {
        self.taps.last().map_or(0, |t| t.0 + 67)
    }
    pub fn add(&mut self, send: &[f32], frames: &mut [[f32; 2]], gain: f32) {
        for (x, y) in send.iter().zip(frames) {
            self.history[self.pos] = *x;
            if gain > 0. {
                let mut a = 0.;
                let mut b = 0.;
                for &(l, r, g) in &self.taps {
                    a += self.history[self.pos.wrapping_sub(l) & 65535] * g;
                    b += self.history[self.pos.wrapping_sub(r) & 65535] * g;
                }
                y[0] += gain * a;
                y[1] += gain * b;
            }
            self.pos = (self.pos + 1) & 65535;
        }
    }
}
