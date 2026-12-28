//! Silent G5 survey. Run with --release --example measure_diffuse, optionally
//! followed by -- --hutubs <absolute path to pp2_HRIRs_measured.sofa>.
//! The dB reference is fixed at unit summed power (half per ear). There is
//! no per-curve normalization, smoothing or fitting to the measured result.
use netcdf_reader::NcFile;
use nsp_binaural::{
    BinauralConfig, BinauralEngine, DecoderMode, ObjectSlice, SceneFrame, sofa::Profile,
};
use rustfft::{Fft, FftPlanner, num_complex::Complex64 as Complex};
use std::{
    f64::consts::{PI, TAU},
    sync::Arc,
};

const RATE: usize = 48_000;
const BLOCK: usize = 480;
const LIMIT_DB: f64 = 1.5;
const H7: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/data/sadie-h7.sofa");
// Sample the ends and the middle of each side of the nominal head radius.
// Well-conditioned endpoint decoders can cancel when interpolated.
const RADII_MM: [f32; 5] = [87.5, 70., 78.75, 98.75, 110.];

#[derive(Clone, Copy)]
pub enum Subject<'a> {
    Analytic,
    H7,
    Hutubs(&'a str),
}

#[derive(Clone, Copy)]
struct Direction {
    // SOFA front, left, up. Weights are fractions of the full sphere.
    xyz: [f64; 3],
    weight: f64,
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

// Independent spherical Voronoi integration for the two known dense grids.
// Project onto the tangent plane at p. A candidate p + x*u + y*v belongs
// to p's cell iff it is closer in angle to p than every other direction q.
// The common length cancels, leaving one linear half-plane per q. This uses
// no triangulation, adjacency table or weights from the renderer.
fn cell_area(p: [f64; 3], points: &[[f64; 3]]) -> f64 {
    let az = p[1].atan2(p[0]);
    let (s, c) = az.sin_cos();
    let u = [-s, c, 0.];
    let v = [-c * p[2], -s * p[2], p[0].hypot(p[1])];
    let mut shape = vec![[-2., -2.], [2., -2.], [2., 2.], [-2., 2.]];
    let mut clipped = Vec::with_capacity(16);
    let mut radius_sq = 8.;
    for &q in points {
        let cos = dot(p, q);
        if p == q || 1. - cos > radius_sq * (1. + cos) {
            continue;
        }
        let (a, b) = (dot(u, q), dot(v, q));
        let signed = |[x, y]: [f64; 2]| 1. - cos - a * x - b * y;
        let mut prev = *shape.last().unwrap();
        let mut d = signed(prev);
        clipped.clear();
        for &cur in &shape {
            let e = signed(cur);
            if (d >= 0.) != (e >= 0.) {
                let t = d / (d - e);
                clipped.push([
                    prev[0] + t * (cur[0] - prev[0]),
                    prev[1] + t * (cur[1] - prev[1]),
                ]);
            }
            if e >= 0. {
                clipped.push(cur);
            }
            prev = cur;
            d = e;
        }
        std::mem::swap(&mut shape, &mut clipped);
        radius_sq = shape.iter().map(|[x, y]| x * x + y * y).fold(0., f64::max);
    }
    assert!(
        shape.len() >= 3 && radius_sq < 4.,
        "incomplete measurement sphere"
    );
    // Signed solid angle of each triangle formed by consecutive vertices
    // and the tangent point. These coordinates have unit normal component.
    let mut area = 0.;
    let mut prev = *shape.last().unwrap();
    for &cur in &shape {
        let [x, y] = prev;
        let [a, b] = cur;
        let product = ((1. + x * x + y * y).sqrt() + 1.) * ((1. + a * a + b * b).sqrt() + 1.);
        area += 2. * (x * b - y * a).atan2(product + x * a + y * b);
        prev = cur;
    }
    assert!(area > 0.);
    area
}

// A second, off-grid integral uses Gauss-Legendre in sin(elevation) and
// equally spaced azimuths, phase-shifted independently on each latitude.
fn quadrature(rings: usize) -> Vec<Direction> {
    let mut grid = Vec::with_capacity(2 * rings * rings);
    let n = rings as f64;
    for row in 0..rings {
        let mut z = (PI * (row as f64 + 0.75) / (n + 0.5)).cos();
        let mut derivative = 0.;
        for _ in 0..16 {
            let (mut p, mut q) = (1., z);
            for k in 2..=rings {
                let k = k as f64;
                (p, q) = (q, ((2. * k - 1.) * z * q - (k - 1.) * p) / k);
            }
            derivative = n * (p - z * q) / (1. - z * z);
            let step = q / derivative;
            z -= step;
            if step.abs() < 1e-15 {
                break;
            }
        }
        let horizontal = (1. - z * z).sqrt();
        let weight = 1. / ((1. - z * z) * derivative * derivative * 2. * n);
        for col in 0..2 * rings {
            let az = TAU * (col as f64 + (row as f64 + 0.5) * 0.618_033_988_749_895) / (2. * n);
            grid.push(Direction {
                xyz: [horizontal * az.cos(), horizontal * az.sin(), z],
                weight,
            });
        }
    }
    assert!((grid.iter().map(|d| d.weight).sum::<f64>() - 1.).abs() < 1e-10);
    grid
}

#[derive(Clone, Copy, Default)]
struct Power {
    left: f64,
    right: f64,
    cross: Complex,
}

impl Power {
    fn total(&self) -> f64 {
        self.left + self.right
    }
    fn norm_squared(&self) -> f64 {
        self.left.powi(2) + self.right.powi(2) + 2. * self.cross.norm_sqr()
    }
}

struct Spectrum {
    bins: Vec<Power>,
    magnitudes: Vec<[f32; 2]>,
    step_hz: usize,
    fft: Arc<dyn Fft<f64>>,
    samples: Vec<Complex>,
    scratch: Vec<Complex>,
}

impl Spectrum {
    fn new(rate: usize, step_hz: usize) -> Self {
        let n = rate / step_hz;
        assert_eq!(n * step_hz, rate);
        let fft = FftPlanner::new().plan_fft_forward(n);
        Self {
            bins: vec![Power::default(); n / 2 + 1],
            magnitudes: Vec::new(),
            step_hz,
            samples: vec![Complex::default(); n],
            scratch: vec![Complex::default(); fft.get_inplace_scratch_len()],
            fft,
        }
    }

    fn add<T: Copy + Into<f64>>(&mut self, weight: f64, left: &[T], right: &[T]) {
        let n = self.samples.len();
        assert!(left.len() <= n / 2 && left.len() == right.len());
        for ((out, &l), &r) in self.samples.iter_mut().zip(left).zip(right) {
            *out = Complex::new(l.into(), r.into());
        }
        self.samples[left.len()..].fill(Complex::default());
        self.fft
            .process_with_scratch(&mut self.samples, &mut self.scratch);
        // Pack both real ears in one transform, then recover their separate
        // complex responses before integrating power across directions.
        for (k, bin) in self.bins.iter_mut().enumerate() {
            let x = self.samples[k];
            let y = self.samples[(n - k) % n].conj();
            let l = (x + y) * 0.5;
            let r = (x - y) * Complex::new(0., -0.5);
            let (pl, pr) = (l.norm_sqr(), r.norm_sqr());
            bin.left += weight * pl;
            bin.right += weight * pr;
            bin.cross += weight * l * r.conj();
            if (2000..=4000).contains(&(k * self.step_hz)) {
                self.magnitudes.push([pl.sqrt() as f32, pr.sqrt() as f32]);
            }
        }
    }

    // Bound extrema *between* FFT samples for the finite captured IRs.
    // With at least twice the IR length, inverse-transforming the mean
    // power recovers the aperiodic autocorrelation r without wraparound.
    // P(w) = r[0] + 2 sum r[k] cos(k w). Linear interpolation's error is
    // at most max|P''| times the squared angular grid spacing divided by 8.
    fn between_bin_power_error(&self) -> f64 {
        let n = self.samples.len();
        let mut autocorrelation: Vec<_> = (0..n)
            .map(|i| Complex::new(self.bins[i.min(n - i)].total(), 0.))
            .collect();
        FftPlanner::new()
            .plan_fft_inverse(n)
            .process(&mut autocorrelation);
        let moment = autocorrelation[..n / 2]
            .iter()
            .enumerate()
            .map(|(k, x)| (k as f64).powi(2) * x.norm() / n as f64)
            .sum::<f64>();
        (PI / n as f64).powi(2) * moment
    }

    // A flat output can satisfy the diffuse gate with no spatial cues.
    // Compare directional magnitudes to the original HRIRs after only
    // common (both-ear) field equalization. Delay does not affect magnitude.
    fn directional_rms(&self, raw: &Self, grid: &[Direction]) -> (f64, f64) {
        let lo = 2000 / self.step_hz;
        let count = 4000 / self.step_hz - lo + 1;
        assert_eq!(self.magnitudes.len(), count * grid.len());
        assert_eq!(raw.magnitudes.len(), self.magnitudes.len());
        let mut measured = 0.;
        let mut flat = 0.;
        for (i, direction) in grid.iter().enumerate() {
            for k in 0..count {
                let j = i * count + k;
                let divisor = raw.bins[lo + k].total().sqrt();
                for ear in 0..2 {
                    let expected = f64::from(raw.magnitudes[j][ear]) / divisor;
                    measured +=
                        direction.weight * (f64::from(self.magnitudes[j][ear]) - expected).powi(2);
                    flat += direction.weight * (std::f64::consts::FRAC_1_SQRT_2 - expected).powi(2);
                }
            }
        }
        (
            (measured / count as f64).sqrt(),
            (flat / count as f64).sqrt(),
        )
    }
}

// Only the named, canonical H7 and pp2 measurement sets are accepted here.
// Read original measurements in their native sample rate, including pp2 at
// 44.1 kHz. A comparison after conversion would hide a resampler error.
fn measured_grid(path: &str, step: usize) -> (Vec<Direction>, Spectrum) {
    let profile = Profile::load(path).unwrap();
    let raw = NcFile::open(path).unwrap();
    let read = |key: &str| raw.read_variable_as_f64(key).unwrap();
    let source = raw.variable("SourcePosition").unwrap();
    let attribute = |key: &str| source.attribute(key).unwrap().value.as_string().unwrap();
    assert_eq!(attribute("Type"), "spherical");
    assert!(attribute("Units").starts_with("degree, degree"));
    assert_eq!(read("ListenerView").as_slice().unwrap(), [1., 0., 0.]);
    assert_eq!(read("ListenerUp").as_slice().unwrap(), [0., 0., 1.]);
    assert_eq!(read("ListenerPosition").as_slice().unwrap(), [0., 0., 0.]);
    let receivers = read("ReceiverPosition");
    let ears = receivers.as_slice().unwrap();
    assert!(ears[1] > 0. && ears[4] < 0.);
    let rate = read("Data.SamplingRate").as_slice().unwrap()[0];
    assert!(rate == 44100. || rate == 48000.);
    let positions = read("SourcePosition");
    let measurements = read("Data.IR");
    let m = positions.shape()[0];
    assert_eq!(positions.shape(), [m, 3]);
    assert_eq!(measurements.shape(), [m, 2, 256]);
    assert_eq!(profile.measured_areas().len(), m);
    let areas = profile.measured_areas();
    assert!(areas.iter().all(|&v| v.is_finite() && v > 0.));
    let solid_angle = areas.iter().map(|&v| f64::from(v)).sum::<f64>();
    assert!(
        (solid_angle - 4. * PI).abs() < 1e-5,
        "renderer grid area {solid_angle} sr"
    );
    let points: Vec<_> = positions
        .as_slice()
        .unwrap()
        .chunks_exact(3)
        .map(|p| {
            let (s, c) = p[0].to_radians().sin_cos();
            let (z, h) = p[1].to_radians().sin_cos();
            [c * h, s * h, z]
        })
        .collect();
    let mut grid = Vec::with_capacity(m);
    let mut field = Spectrum::new(rate as usize, step);
    let mut area_difference = 0.;
    let ir = measurements.as_slice().unwrap();
    for (i, &xyz) in points.iter().enumerate() {
        let loaded = profile.directions()[i].map(f64::from);
        assert!(
            xyz.into_iter()
                .zip(loaded)
                .all(|(x, y)| (x - y).abs() < 1e-5)
        );
        let area = cell_area(xyz, &points);
        area_difference += (area - f64::from(areas[i])).abs();
        let weight = area / (4. * PI);
        grid.push(Direction { xyz, weight });
        let (l, r) = ir[i * 512..(i + 1) * 512].split_at(256);
        field.add(weight, l, r);
    }
    let total = grid.iter().map(|p| p.weight).sum::<f64>();
    assert!((total - 1.).abs() < 1e-9, "incomplete solid angle {total}");
    println!(
        "input={path} rate_hz={rate} measurements={m} support_points={} reference_radius_m={:.6} solid_angle_sr={:.9} renderer_area_l1_sr={area_difference:.8}",
        profile.directions().len(),
        profile.reference_radius_m(),
        total * 4. * PI
    );
    (grid, field)
}

fn capture(engine: &mut BinauralEngine, grid: &[Direction], direct: bool, step: usize) -> Spectrum {
    let mut spectrum = Spectrum::new(RATE, step);
    let mut impulse = [0.; BLOCK];
    impulse[0] = 1.;
    let mut left = vec![0f32; 2 * BLOCK];
    let mut right = left.clone();
    let mut tail_peak = 0f32;
    for &Direction {
        xyz: [front, side, up],
        weight,
    } in grid
    {
        engine.reset();
        left.fill(f32::NAN);
        right.fill(f32::NAN);
        let mut source = ObjectSlice {
            slot_id: 19,
            generation: 1,
            gain: 1.,
            pcm: &impulse,
            // Two metres, Windows right/up/back. No renderer coordinate helpers.
            raw_xyz_m: [-2. * side, 2. * up, -2. * front],
        };
        for frame in 0..2 {
            let scene = SceneFrame {
                seq: frame as u64,
                frames: BLOCK,
                discontinuity: false,
                objects: std::slice::from_ref(&source),
                beds: &[],
                lfe: None,
            };
            let range = frame * BLOCK..(frame + 1) * BLOCK;
            engine
                .process_block(&scene, &mut left[range.clone()], &mut right[range])
                .unwrap();
            if frame == 0 {
                let m = engine.metrics();
                assert_eq!(
                    (m.active_direct_objects, m.overflow_hoa_objects),
                    (u32::from(direct), u32::from(!direct))
                );
            }
            source.pcm = &[0.; BLOCK];
        }
        assert!(left.iter().chain(&right).all(|v| v.is_finite()));
        let peak = left[BLOCK..]
            .iter()
            .chain(&right[BLOCK..])
            .map(|v| v.abs())
            .fold(0., f32::max);
        tail_peak = tail_peak.max(peak);
        spectrum.add(weight, &left, &right);
    }
    println!("points={} second_block_peak={tail_peak:.3e}", grid.len());
    spectrum
}

fn db(power: f64) -> f64 {
    10. * power.log10()
}

fn report(label: &str, data: &Spectrum) -> f64 {
    let step = data.step_hz;
    let end = (data.bins.len() - 1) * step;
    let mut bound = 0.;
    for (lo, hi) in [
        (0, 2000 - step),
        (2000, 4000),
        (4000 + step, 8000),
        (8000 + step, 16000),
        (16000 + step, 20000),
        // pp2's measured response stops at 22.05 kHz. Keep the render
        // above that frequency separate from the measured bandwidth.
        (20000 + step, 22050),
        (22050 + step, end),
    ] {
        if lo > hi {
            continue;
        }
        let mut bounds = [(f64::INFINITY, f64::NEG_INFINITY); 3];
        let mut worst_hz = lo;
        let mut worst_db = 0_f64;
        for hz in (lo..=hi).step_by(step) {
            let p = data.bins[hz / step];
            let summed = db(p.total());
            if lo == 2000 {
                assert!(
                    summed.is_finite() && p.left > 0. && p.right > 0.,
                    "{label}: invalid ear level at {hz} Hz"
                );
            }
            if summed.abs() > worst_db.abs() {
                worst_db = summed;
                worst_hz = hz;
            }
            for ((low, high), level) in
                bounds
                    .iter_mut()
                    .zip([summed, db(2. * p.left), db(2. * p.right)])
            {
                *low = low.min(level);
                *high = high.max(level);
            }
        }
        let [(min, max), (lmin, lmax), (rmin, rmax)] = bounds;
        println!(
            "{label} hz={lo}..{hi} sum_db={min:.5}..{max:.5} left_db={lmin:.5}..{lmax:.5} right_db={rmin:.5}..{rmax:.5} worst_sum_hz={worst_hz}"
        );
        if lo == 2000 {
            let error = data.between_bin_power_error();
            let lower = 10_f64.powf(min / 10.) - error;
            let upper = 10_f64.powf(max / 10.) + error;
            bound = if lower > 0. {
                db(lower).abs().max(db(upper).abs())
            } else {
                f64::INFINITY
            };
            println!(
                "{label} hz=2000..4000 sampled_abs_db={:.6} between_bin_power_error_bound={error:.8} finite_capture_abs_db_bound={bound:.6}",
                worst_db.abs()
            );
        }
    }
    bound
}

fn compare(label: &str, reference: &Spectrum, measured: &Spectrum) {
    let step = measured.step_hz;
    let mut energy_db = 0_f64;
    let (mut error, mut scale) = (0., 0.);
    for k in 2000 / step..=4000 / step {
        let (a, b) = (reference.bins[k], measured.bins[k]);
        energy_db = energy_db.max(db(b.total() / a.total()).abs());
        let diff = Power {
            left: a.left - b.left,
            right: a.right - b.right,
            cross: a.cross - b.cross,
        };
        error += diff.norm_squared();
        scale += a.norm_squared();
    }
    let covariance = (error / scale).sqrt();
    assert!(covariance.is_finite());
    println!(
        "{label} hz=2000..4000 peak_sum_delta_db={energy_db:.5} covariance_relative_frobenius={covariance:.6}"
    );
}

/// Full measured grid for both modes. The example increases frequency
/// resolution and the independent integration order for interpolation.
fn measure(subject: Subject<'_>, exhaustive: bool) -> f64 {
    let step = if exhaustive { 5 } else { 25 };
    let off_grid = quadrature(if exhaustive { 40 } else { 16 });
    let (name, raw) = match subject {
        Subject::Analytic => ("analytic", None),
        Subject::H7 => ("sadie_h7", Some(measured_grid(H7, step))),
        Subject::Hutubs(path) => ("hutubs", Some(measured_grid(path, step))),
    };
    println!(
        "head={name} step_hz={step} capture_frames={} output_hz={RATE} off_grid_points={}",
        2 * BLOCK,
        off_grid.len()
    );
    if let Some((_, source)) = &raw {
        report(&format!("head={name} grid=measured raw_hrir"), source);
    }
    let mut worst = 0_f64;
    for decoder in [DecoderMode::BiMagLs, DecoderMode::MagLsPc] {
        let mut cfg = match subject {
            Subject::Analytic => BinauralConfig::reference(),
            _ => BinauralConfig::default(),
        };
        if let Subject::Hutubs(path) = subject {
            cfg.hybrid.sofa_path = Some(path.to_owned());
        }
        cfg.block_frames = BLOCK;
        cfg.equal_loudness_match = false;
        cfg.hybrid.near_field_dvf = false;
        cfg.hybrid.externalization = 0.;
        cfg.hybrid.decoder = decoder;
        // Only decoder changes are structural. Reuse its engine and reset
        // between directions so previous objects, tails and ramps are absent.
        let mut engine = BinauralEngine::new(cfg.clone(), Arc::default()).unwrap();
        for radius_mm in RADII_MM {
            cfg.hybrid.head_radius_m = radius_mm / 1000.;
            let mut worst_radius = 0_f64;
            for order in [3, 4] {
                cfg.hybrid.hoa_order = order;
                let mut direct = None;
                for path_a in [true, false] {
                    // CI repeats the two radius-dependent HOA decoders. The
                    // example additionally recaptures direct for each radius.
                    if !exhaustive && path_a && radius_mm != RADII_MM[0] {
                        continue;
                    }
                    cfg.hybrid.max_direct_objects = usize::from(path_a);
                    assert!(engine.update(&cfg));
                    let path = if path_a { "A" } else { "B" };
                    let label = format!(
                        "head={name} decoder={decoder:?} order={order} path={path} radius_mm={radius_mm}"
                    );
                    let measured = if let Some((grid, reference)) = &raw {
                        let output = capture(&mut engine, grid, path_a, step);
                        worst_radius =
                            worst_radius.max(report(&format!("{label} grid=measured"), &output));
                        let (rms, flat) = output.directional_rms(reference, grid);
                        println!(
                            "{label} hz=2000..4000 directional_magnitude_rms={rms:.6} flat_rms={flat:.6}"
                        );
                        assert!(rms.is_finite() && flat.is_finite());
                        if path_a {
                            assert!(
                                rms < flat,
                                "{label}: measured direct response lost directional cues"
                            );
                        }
                        Some(output)
                    } else {
                        None
                    };
                    let field = capture(&mut engine, &off_grid, path_a, step);
                    worst_radius =
                        worst_radius.max(report(&format!("{label} grid=independent"), &field));
                    if let Some(anchors) = &measured {
                        compare(
                            &format!("{label} grid=measured_vs_independent"),
                            anchors,
                            &field,
                        );
                    }
                    if path_a {
                        direct = Some((measured, field));
                    } else if let Some((a_anchors, a_field)) = &direct {
                        if let (Some(a), Some(b)) = (a_anchors, &measured) {
                            compare(&format!("{label} grid=measured A_vs_B"), a, b);
                        }
                        compare(&format!("{label} grid=independent A_vs_B"), a_field, &field);
                    }
                }
            }
            println!(
                "head={name} decoder={decoder:?} radius_mm={radius_mm} worst_bound_db={worst_radius:.6}"
            );
            worst = worst.max(worst_radius);
        }
    }
    println!("head={name} g5_finite_capture_abs_db_bound={worst:.6} limit_db={LIMIT_DB}");
    worst
}

pub fn check(subjects: &[Subject<'_>], exhaustive: bool) {
    let worst = subjects
        .iter()
        .map(|&s| measure(s, exhaustive))
        .fold(0., f64::max);
    assert!(
        worst <= LIMIT_DB,
        "G5 2–4 kHz finite-capture deviation bound {worst:.6} dB exceeds limit"
    );
}

#[cfg(not(test))]
fn main() {
    let mut args = std::env::args().skip(1);
    let hutubs = match args.next().as_deref() {
        None => None,
        Some("--hutubs") => Some(
            args.next()
                .expect("expected an absolute HUTUBS pp2 SOFA path"),
        ),
        Some(other) => panic!("unknown option {other}"),
    };
    assert!(args.next().is_none());
    let mut subjects = vec![Subject::Analytic, Subject::H7];
    if let Some(path) = &hutubs {
        subjects.push(Subject::Hutubs(path));
    }
    check(&subjects, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_quadratures_integrate_known_areas_and_moments() {
        let cardinal = [
            [1., 0., 0.],
            [-1., 0., 0.],
            [0., 1., 0.],
            [0., -1., 0.],
            [0., 0., 1.],
            [0., 0., -1.],
        ];
        for p in cardinal {
            assert!((cell_area(p, &cardinal) - 4. * PI / 6.).abs() < 1e-12);
        }
        for n in [16, 40] {
            let points = quadrature(n);
            for k in 0..3 {
                for power in 1..=8 {
                    let value = points
                        .iter()
                        .map(|p| p.weight * p.xyz[k].powi(power))
                        .sum::<f64>();
                    let expected = if power % 2 == 0 {
                        1. / f64::from(power + 1)
                    } else {
                        0.
                    };
                    assert!((value - expected).abs() < 1e-12);
                }
            }
        }
    }

    #[test]
    fn two_ear_spectrum_keeps_gain_and_phase_including_dc_and_nyquist() {
        let mut spectrum = Spectrum::new(RATE, 25);
        spectrum.add(0.25, &[2., 0.], &[0., -1.]);
        spectrum.add(0.75, &[-1., 0.], &[0., -0.5]);
        for (k, power) in spectrum.bins.iter().enumerate() {
            let expected = Complex::from_polar(1., TAU * (k * 25) as f64 / RATE as f64) * (-0.125);
            assert!((power.left - 1.75).abs() < 1e-12);
            assert!((power.right - 0.4375).abs() < 1e-12);
            assert!((power.cross - expected).norm() < 1e-12);
        }
    }

    #[test]
    fn finite_capture_bound_covers_a_peak_between_bins() {
        let mut spectrum = Spectrum::new(RATE, 25);
        let mut ir = [0.; 398];
        ir[0] = 1.;
        ir[397] = 0.27;
        spectrum.add(1., &ir, &[0.; 398]);
        // The twentieth constructive peak is at 20*48000/397 Hz.
        let bin = 20 * (RATE / 25) / 397;
        let sampled = spectrum.bins[bin]
            .total()
            .max(spectrum.bins[bin + 1].total());
        let exact = 1.27_f64.powi(2);
        let error = spectrum.between_bin_power_error();
        assert!(sampled < exact && sampled + error >= exact);
        assert!((error - 0.27 * (PI * 397. / 1920.).powi(2)).abs() < 1e-10);
    }
}
