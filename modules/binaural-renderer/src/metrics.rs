//! K-weighting at 48 kHz. The LFE bypass is added after measurement.
const FLOOR: f64 = 1e-24;

fn clean(x: f64) -> f64 {
    if x.is_finite() && x.abs() >= FLOOR {
        x
    } else {
        0.
    }
}

#[derive(Default, Clone, Copy)]
struct Filter([f64; 2]);
impl Filter {
    fn step(&mut self, x: f64, b: [f64; 3], a: [f64; 2]) -> f64 {
        let y = b[0] * x + self.0[0];
        let z1 = b[1] * x - a[0] * y + self.0[1];
        let z2 = b[2] * x - a[1] * y;
        // Flush the coupled state as a pair. Clipping just one delay first
        // breaks pole cancellation and can sustain a silent-input limit cycle.
        self.0 = if z1.is_finite() && z2.is_finite() && z1.abs().max(z2.abs()) >= FLOOR {
            [z1, z2]
        } else {
            [0.; 2]
        };
        y
    }
}
#[derive(Default, Clone, Copy)]
struct Weight([[Filter; 2]; 2]);
impl Weight {
    fn energy(&mut self, x: [f32; 2]) -> f64 {
        let mut sum = 0.;
        for ([s, h], x) in self.0.iter_mut().zip(x) {
            let y = s.step(
                clean(x.into()),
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
/// Returns negative infinity if no complete window passes the absolute gate.
pub fn integrated_lufs(stereo: &[[f32; 2]]) -> f64 {
    const HOP: usize = 4800;
    // Replay the meter for the relative gate, keeping four 100 ms sums
    // instead of allocating per-sample and per-window histories.
    let mean = |threshold: f64| {
        let mut f = Weight::default();
        let mut hops = [0.; 4];
        let mut n = 0usize;
        let mut sum = 0.;
        for (i, hop) in stereo.chunks_exact(HOP).enumerate() {
            hops[i % 4] = hop.iter().map(|&x| f.energy(x)).sum::<f64>();
            if i < 3 {
                continue;
            }
            let p = hops.iter().sum::<f64>() / (4 * HOP) as f64;
            if p >= threshold {
                n += 1;
                sum += p;
            }
        }
        sum / n.max(1) as f64
    };
    let absolute = 10f64.powf((-70. + 0.691) / 10.);
    let relative = mean(absolute) / 10.;
    -0.691 + 10. * mean(absolute.max(relative)).log10()
}
pub fn correlation(frames: &[[f32; 2]]) -> (f32, f32) {
    let (mut l, mut r, mut lr) = (0f64, 0f64, 0f64);
    for &[a, b] in frames {
        let (a, b) = (clean(a.into()), clean(b.into()));
        l += a * a;
        r += b * b;
        lr += a * b;
    }
    // The floor here is a power. Match the square of the amplitude floor
    // above so quiet, correlated signals retain their actual ILD and IC.
    let (l, r) = (l.max(FLOOR * FLOOR), r.max(FLOOR * FLOOR));
    (
        (10. * (l / r).log10()) as f32,
        (lr / (l * r).sqrt()).clamp(-1., 1.) as f32,
    )
}

#[cfg(test)]
#[test]
fn weighting_reaches_exact_silence_without_a_limit_cycle() {
    let mut meter = Weight::default();
    assert!(meter.energy([1., -1.]) > 0.);
    for _ in 0..24000 {
        meter.energy([0.; 2]);
    }
    for _ in 0..480 {
        assert_eq!(meter.energy([0.; 2]), 0.);
    }
}
