pub const TAPS: usize = 32;
#[derive(Clone, Copy, Default)]
pub(crate) struct Kernel {
    pub ears: [[f32; TAPS]; 2],
    pub itd: f32,
}
impl Kernel {
    pub fn synthetic(az: f32, el: f32, radius: f32, order: Option<u8>) -> Self {
        let side = az.sin() * el.cos();
        let shade = order.map_or(
            0.25 * side + 0.04 * el.sin() + 0.025 * az.cos() * el.cos(),
            |n| crate::hoa_bus::project(az, el, n),
        );
        let mut h = Self {
            itd: 48000. * 3. * radius * side / 343.,
            ..Self::default()
        };
        for (ear, s) in h.ears.iter_mut().zip([shade, -shade]) {
            // A minimum-phase high shelf and a modest broadband ILD.
            ear[0] = 0.70 + s * 0.65;
            ear[1] = -0.20 * s;
        }
        h
    }
}
