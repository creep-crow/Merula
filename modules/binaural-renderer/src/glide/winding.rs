// Resolve the integer winding only when an endpoint or relative phasor
// crosses a near-right angle. Keep the original FFT sample and magnitude.
// The 768-point analysis permits de-rotation by 96 taps using eighth roots
// of unity. This carrier cancels from conj(A) B in the refined samples.
use realfft::num_complex::Complex32 as C;
const ROOT: f32 = std::f32::consts::FRAC_1_SQRT_2;
const OCT: [C; 8] = [
    C::new(1., 0.),
    C::new(ROOT, ROOT),
    C::new(0., 1.),
    C::new(-ROOT, ROOT),
    C::new(-1., 0.),
    C::new(-ROOT, -ROOT),
    C::new(0., -1.),
    C::new(ROOT, -ROOT),
];
const SUPPORT: usize = 12;
const LEFT: usize = SUPPORT / 2 - 1;
const SUB: usize = 4;
const fn weights(t: f32) -> [f32; SUPPORT] {
    let mut row = [1.; SUPPORT];
    let mut i = 0;
    while i < SUPPORT {
        let mut j = 0;
        while j < SUPPORT {
            if i != j {
                row[i] *= (t + (LEFT as f32 - j as f32)) / (i as f32 - j as f32);
            }
            j += 1;
        }
        i += 1;
    }
    row
}
const QUARTERS: [[f32; SUPPORT]; SUB - 1] = [weights(0.25), weights(0.5), weights(0.75)];
#[inline]
fn dot(x: C, y: C) -> f32 {
    x.re * y.re + x.im * y.im
}
#[inline]
fn turns(x: C, y: C) -> i32 {
    let sign = x.im.is_sign_negative();
    if sign == y.im.is_sign_negative() {
        return 0;
    }
    let cross = x.re * y.im - x.im * y.re;
    if sign && cross < 0. {
        -1
    } else if !sign && cross > 0. {
        1
    } else {
        0
    }
}
#[inline(never)]
fn resolve(a: &[C], b: &[C], k: usize, l: C, r: C) -> i32 {
    let start = k - LEFT;
    let mut pa = [C::default(); SUPPORT];
    let mut pb = [C::default(); SUPPORT];
    for i in 0..SUPPORT {
        let ph = OCT[i % 8];
        pa[i] = a[start + i] * ph;
        pb[i] = b[start + i] * ph;
    }
    let sample = |w: &[f32; SUPPORT]| {
        let mut v = C::default();
        let mut z = C::default();
        for i in 0..SUPPORT {
            v += pa[i] * w[i];
            z += pb[i] * w[i];
        }
        [v, z]
    };
    let count = |pair: [C; 2], next: [C; 2], prev: C, current: C| {
        let da = pair[0].conj() * next[0];
        let db = pair[1].conj() * next[1];
        // turns(da,db) counts wraps lost by forming the relative
        // increment first. Subtract them from the shortest-arc count.
        if da.norm_sqr() > 0. && db.norm_sqr() > 0. {
            turns(prev, current) - turns(da, db)
        } else {
            0
        }
    };
    let sharp = |x: [C; 2], y: [C; 2]| dot(x[0], y[0]) < 0. || dot(x[1], y[1]) < 0.;
    // Continue each endpoint separately. Near a common notch the two
    // responses can rotate in opposite directions, and their ratio can
    // complete a whole turn between two nearly identical samples.
    let mut pair = [pa[LEFT], pb[LEFT]];
    let mut prev = l;
    let mut sum = 0;
    for (i, (next, current)) in QUARTERS
        .iter()
        .map(sample)
        .map(|[a, b]| ([a, b], a.conj() * b))
        .chain(std::iter::once(([pa[LEFT + 1], pb[LEFT + 1]], r)))
        .enumerate()
    {
        let (mut x, mut y, mut a, mut b) = (pair, next, prev, current);
        let mut start = i as f32 / SUB as f32;
        let mut span = 1. / SUB as f32;
        for _ in 0..6 {
            if !sharp(x, y) {
                break;
            }
            span *= 0.5;
            let z = sample(&weights(start + span));
            let mid = z[0].conj() * z[1];
            if sharp(x, z) {
                sum += count(z, y, mid, b);
                y = z;
                b = mid;
            } else {
                sum += count(x, z, a, mid);
                x = z;
                a = mid;
                start += span;
            }
        }
        sum += count(x, y, a, b);
        prev = current;
        pair = next;
    }
    sum
}
/// Return extra turns relative to the usual wrapped difference from k to
/// k+1. Subtract instead when traversing the bins in reverse.
pub(super) fn extra_turns(a: &[C], b: &[C], k: usize) -> i32 {
    const {
        assert!(super::FFT == 768 && crate::SAMPLE_RATE_HZ == 48000);
    }
    if !(32..=303).contains(&k) {
        return 0;
    }
    let (x, y) = (a[k].conj() * b[k], a[k + 1].conj() * b[k + 1]);
    if dot(x, y) >= 0. && dot(a[k], a[k + 1]) >= 0. && dot(b[k], b[k + 1]) >= 0. {
        return 0;
    }
    resolve(a, b, k, x, y) - turns(x, y)
}
