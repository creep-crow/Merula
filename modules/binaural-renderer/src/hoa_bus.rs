//! Ear-aligned Phase 0 decoder. Project the two short head-shadow filters
//! onto real ACN/SN3D harmonics. Evaluate the matrix product per direction
//! before mixing, keeping propagation delay separate from spectral panning.
pub fn n3d_scale(n: u8) -> f32 {
    (2. * n as f32 + 1.).sqrt()
}
pub fn encode(az: f32, el: f32, order: u8) -> [f32; 25] {
    let mut out = [0.; 25];
    let z = el.sin();
    let mut diagonal = 1.;
    for m in 0..=usize::from(order.min(4)) {
        let mut p = diagonal;
        let mut prev = 0.;
        let mut norm = if m == 0 { 1. } else { 2. };
        for k in 1..=2 * m {
            norm /= k as f32;
        }
        let (s, c) = (m as f32 * az).sin_cos();
        for n in m..=usize::from(order.min(4)) {
            let i = n * (n + 1);
            let value = p * f32::sqrt(norm);
            out[i - m] = value * s;
            out[i + m] = value * c;
            let next = ((2 * n + 1) as f32 * z * p - (n + m) as f32 * prev) / (n + 1 - m) as f32;
            prev = p;
            p = next;
            norm *= (n + 1 - m) as f32 / (n + 1 + m) as f32;
        }
        diagonal *= (2 * m + 1) as f32 * el.cos();
    }
    out
}
pub fn project(az: f32, el: f32, order: u8) -> f32 {
    let y = encode(az, el, order);
    // Keep only lateral (odd-about-median) components.  Front/back and
    // elevation harmonics belong to the common spectral response and must not
    // be fed into an interaural level difference.
    0.25 * y[1] - 0.02 * y[9]
}
