//! Silent black-box G3/G4 measurements. Run from the crate with
//! `cargo run --profile test --example measure_motion -- --dense`.
//! The optional `--suite g3-all` renders all tones and pink bursts at every
//! measured H7 vertex, which takes considerably longer than the CI grid.
//! `--suite handoff-risk` screens all measured H7 vertices by their measured
//! impulse responses, then replays both fades at the flagged frequencies.
//! Add `--raw` to print one CSV row prefixed by `H7,` per direction/frequency/
//! ear, including unflagged rows. With `--dense`, a second set marked
//! `H7fine,` uses the 82 motion positions at 50 Hz steps, omitting multiples
//! of 500 Hz. The same screen accepts `--magls-pc`.
//! `--suite handoff-grid` checks 50 Hz steps at every H7 vertex plus the
//! 82 motion positions. `--dense` checks every 25 Hz from 2 to 16 kHz.
//! For the extended grid use `--suite handoff-grid --five-hz` (2,801 tones).
//! Add `--interpolated` to scan an independent 832-position lattice instead
//! of the H7 vertices and motion positions, at the same frequency spacing.
//! Grid rows append the predicted rise above the louder endpoint for each
//! route. The worst rise on each route is replayed through the renderer.
//! Tone excursions are diagnostics. The G4 loss gate integrates power over
//! a full ERB at each listener-band centre before comparing the endpoints.
//! For quick triage, `--suite handoff-probe --point AZ_DEG EL_DEG HZ`
//! replays one tone and its full band in both directions. Diagnostic only.
//! `--suite lf-grid [--sofa ABSOLUTE_PATH] [--radius-mm 87.5] [--dense]`
//! probes impulse phase at 31.5 Hz and every 5 Hz from 30 to 1500. Uses
//! H7 by default. This and the `endpoints` suite accept a free-field SOFA.
//! The bounded direction sets cover measured rows, a Fibonacci sphere and
//! positions near the nadir. Dense mode also probes the -75 degree ring.
//! `--suite endpoints [--raw]` compares stationary A and B before a fade.
//! It reports direction-weighted whole-band level and ILD differences.
//! The `alignment` and `handoff-risk` suites identify each directional
//! correction from public impulse responses. `--nodes 16|48|64` can check
//! a candidate with a different number of interpolation intervals.
//! In `--analytic` mode the alignment and handoff screens use the two
//! uncorrected paths only. The latter uses the motion positions as controls.
//! The renderer receives real mono PCM. Complex responses below come from two
//! runs of cos and sin through the same scene or from measured impulses.
use nsp_binaural::{
    AtomicHeadPoseSlot, BinauralConfig, BinauralEngine, DecoderMode, HeadPose, HrtfProvider,
    ObjectSlice, SceneFrame, sofa::Profile,
};
use rustfft::{FftPlanner, num_complex::Complex64 as C};
use std::{
    f64::consts::{FRAC_PI_2, TAU},
    sync::{Arc, OnceLock},
};

const FS: f64 = 48_000.;
const CENTRE: f64 = 48.;
// 60 ms. Keep the independent, f64 input-weight oracle in this file.
const FADE: usize = 2880;
fn quintic(u: f64) -> f64 {
    u.powi(3) * (10. + u * (-15. + 6. * u))
}
const N: usize = 480;
const LF: [f64; 12] = [
    31.5, 40., 50., 63., 100., 125., 250., 500., 750., 1000., 1250., 1500.,
];
const ANGLES: &[(f64, f64)] = &[
    (0., 0.),
    (90., 0.),
    (-90., 0.),
    (180., 0.),
    (0., 90.),
    (30., -30.),
    (-30., -30.),
    // The linear-angle fade exceeded 20 us at -30/-45 and 31.5 Hz.
    (30., -45.),
    (-30., -45.),
    (60., 45.),
    (-60., 45.),
    // Deep, asymmetric notches found by the all-anchor sweep.
    (-50., -75.),
    (50., -75.),
    (76.7, -75.),
    (175., -81.),
    (180., -81.),
    // Handoff phase reversals near the 2 kHz edge and at 10 kHz.
    (40., -81.),
    (160., -81.),
    (-90., -45.),
];
const PATHS: [&str; 4] = ["A", "A->B", "B", "B->A"];

type Stereo = [f64; 2];
type Phasor = [C; 2];

#[path = "support/endpoints.rs"]
mod endpoints;
#[path = "support/handoff_erb.rs"]
mod handoff_erb;
#[path = "support/motion_erb.rs"]
mod motion_erb;

// Glasberg & Moore (1990), ERB_N in hertz. Space the 38 centres
// uniformly on the ERB-rate scale, including 2 and 16 kHz. The factor
// 21.4 cancels in interpolation. The spacing is under half an ERB.
fn erb_width(hz: f64) -> f64 {
    24.7 * (1. + 0.00437 * hz)
}

fn erb_centres() -> [f64; 38] {
    let lo = erb_width(2000.);
    let hi = erb_width(16000.);
    std::array::from_fn(|i| match i {
        0 => 2000.,
        37 => 16000.,
        _ => (lo * (hi / lo).powf(i as f64 / 37.) / 24.7 - 1.) / 0.00437,
    })
}

#[derive(Default)]
struct Worst {
    value: f64,
    input: String,
    n: usize,
}

impl Worst {
    fn diagnostic(&self, name: &str) {
        assert_ne!(self.n, 0, "no measurements for {name}");
        println!(
            "DIAG {name} max={:.7} limit=1.5 n={} {}",
            self.value, self.n, self.input
        );
    }
    fn record(&mut self, value: f64, input: impl FnOnce() -> String) {
        assert!(value.is_finite(), "non-finite measurement at {}", input());
        if self.n == 0 || value > self.value {
            self.value = value;
            self.input = input();
        }
        self.n += 1;
    }

    fn check(&self, name: &str, limit: f64) -> bool {
        assert_ne!(self.n, 0, "no measurements for {name}");
        let pass = self.value < limit;
        println!(
            "{} {name} max={:.7} limit={limit} n={} {}",
            if pass { "PASS" } else { "FAIL" },
            self.value,
            self.n,
            self.input
        );
        pass
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Direction {
    az: f64,
    el: f64,
    yaw: f64,
}

impl Direction {
    fn new(az: f64, el: f64) -> Self {
        Self { az, el, yaw: 0. }
    }

    fn from_sofa(point: [f32; 3]) -> Self {
        let [x, y, z] = point.map(f64::from);
        Self::new(y.atan2(x).to_degrees(), z.atan2(x.hypot(y)).to_degrees())
    }

    fn side(self) -> f64 {
        (self.az - self.yaw).to_radians().sin() * self.el.to_radians().cos()
    }

    fn windows(self) -> [f64; 3] {
        let (s, c) = self.az.to_radians().sin_cos();
        let (z, r) = self.el.to_radians().sin_cos();
        // SADIE H7 was measured at 1.2 m. No near-field processing.
        [-1.2 * s * r, 1.2 * z, -1.2 * c * r]
    }
}

fn directions(dense: bool) -> Vec<Direction> {
    let mut dirs: Vec<_> = ANGLES.iter().map(|&(a, e)| Direction::new(a, e)).collect();
    if dense {
        for el in [-45., 0., 45.] {
            for az in (-165..=180).step_by(15) {
                if !ANGLES.contains(&(f64::from(az), el)) {
                    dirs.push(Direction::new(f64::from(az), el));
                }
            }
        }
    }
    dirs
}

#[cfg(not(test))]
fn interpolated_directions() -> Vec<Direction> {
    // Shift a spherical Fibonacci lattice away from both poles. Add half
    // steps near sparse elevation rings, independent of all HRIR vertices.
    let mut directions: Vec<_> = (0..256)
        .map(|i| {
            let u = (f64::from(i) + 0.5) / 256.;
            let az = (((f64::from(i) + 0.5) * 137.507_764_050_037_85) % 360.) - 180.;
            let el = (1. - 2. * u).asin().to_degrees();
            Direction::new(az, el)
        })
        .collect();
    for el in [-87.25, -81.25, -80.75, -75.25, -71.75, -64.25, 70.75, 81.25] {
        for i in -36..36 {
            directions.push(Direction::new(f64::from(i) * 5.0 + 0.5, el));
        }
    }
    directions
}

pub fn dry(analytic: bool) -> BinauralConfig {
    let mut cfg = if analytic {
        BinauralConfig::reference()
    } else {
        BinauralConfig::default()
    };
    assert_eq!(cfg.hybrid.reference, analytic);
    assert_eq!(cfg.hybrid.decoder, DecoderMode::BiMagLs);
    assert_eq!(cfg.sample_rate, FS as u32);
    cfg.hybrid.externalization = 0.;
    cfg.equal_loudness_match = false;
    cfg
}

struct Probe {
    e: BinauralEngine,
    slot: Arc<AtomicHeadPoseSlot>,
    cfg: BinauralConfig,
    seq: u64,
    frames: u64,
}

impl Probe {
    fn new(cfg: &BinauralConfig, frames: usize, direct: bool) -> Self {
        let slot = Arc::new(AtomicHeadPoseSlot::new());
        let mut cfg = cfg.clone();
        cfg.block_frames = frames;
        cfg.hybrid.max_direct_objects = usize::from(direct);
        let e = BinauralEngine::new(cfg.clone(), slot.clone()).unwrap();
        Self {
            e,
            slot,
            cfg,
            seq: 0,
            frames: 0,
        }
    }

    fn route(&mut self, direct: bool) {
        self.cfg.hybrid.max_direct_objects = usize::from(direct);
        assert!(self.e.update(&self.cfg));
    }

    fn restart(&mut self, direct: bool) {
        self.route(direct);
        self.e.reset();
    }

    fn verify(&self, direct: bool) {
        let m = self.e.metrics();
        assert_eq!(self.e.is_direct_object(7, 1), direct);
        assert_eq!(m.active_direct_objects, u32::from(direct));
        assert_eq!(m.overflow_hoa_objects, u32::from(!direct));
    }

    fn block(&mut self, d: Direction, input: &[f32]) -> Vec<Stereo> {
        self.seq += 1;
        self.frames += input.len() as u64;
        let (s, c) = (d.yaw.to_radians() * 0.5).sin_cos();
        assert!(self.slot.publish(HeadPose {
            quat_xyzw: [0., 0., s as f32, c as f32],
            timestamp_ns: self.frames * 1_000_000_000 / 48_000,
            flags: 1,
            ..HeadPose::default()
        }));
        let scene = SceneFrame {
            seq: self.seq,
            frames: input.len(),
            discontinuity: false,
            objects: &[ObjectSlice {
                slot_id: 7,
                generation: 1,
                raw_xyz_m: d.windows(),
                gain: 1.,
                pcm: input,
            }],
            beds: &[],
            lfe: None,
        };
        let mut l = vec![f32::NAN; input.len()];
        let mut r = l.clone();
        self.e.process_block(&scene, &mut l, &mut r).unwrap();
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        l.into_iter()
            .zip(r)
            .map(|(l, r)| [l.into(), r.into()])
            .collect()
    }

    fn run(&mut self, d: Direction, input: &[f32]) -> Vec<Stereo> {
        assert!(input.len().is_multiple_of(self.cfg.block_frames));
        input
            .chunks_exact(self.cfg.block_frames)
            .flat_map(|x| self.block(d, x))
            .collect()
    }

    fn impulse(&mut self, d: Direction, direct: bool, offset: Option<usize>) -> Vec<Stereo> {
        let n = self.cfg.block_frames;
        self.restart(direct);
        let pre = if offset.is_some() { 2880usize } else { 960 };
        self.run(d, &vec![0.; pre.next_multiple_of(n)]);
        self.verify(direct);
        if offset.is_some() {
            self.route(!direct);
        }
        let at = offset.unwrap_or(0);
        let mut input = vec![0.; (at + 960).next_multiple_of(n)];
        input[at] = 1.;
        let mut y = self.run(d, &input);
        self.verify(if offset.is_some() { !direct } else { direct });
        assert!(y[..at].iter().flatten().all(|x| x.abs() < 1e-7));
        assert!(y[at + 800..].iter().flatten().all(|x| x.abs() < 1e-6));
        y.drain(..at);
        y.truncate(960);
        y
    }
}

fn response(ir: &[Stereo], hz: f64) -> Phasor {
    let z = C::from_polar(1., -TAU * hz / FS);
    let mut y = [C::default(); 2];
    for frame in ir.iter().rev() {
        for ear in 0..2 {
            y[ear] = y[ear] * z + frame[ear];
        }
    }
    y
}

fn delay(ir: &[Stereo]) -> Stereo {
    // Signed first moment = -d phase / d omega at DC. An energy centroid
    // would move with spectral colour even for a zero-delay all-pass.
    std::array::from_fn(|ear| {
        let dc = ir.iter().map(|v| v[ear]).sum::<f64>();
        assert!(dc.abs() > 1e-6, "missing DC in ear {ear}");
        ir.iter()
            .enumerate()
            .map(|(i, v)| i as f64 * v[ear])
            .sum::<f64>()
            / dc
    })
}

struct Target {
    filters: Vec<Stereo>,
    propagation: f64,
}

fn h7() -> &'static Profile {
    static H7: OnceLock<Profile> = OnceLock::new();
    H7.get_or_init(|| {
        Profile::load(concat!(env!("CARGO_MANIFEST_DIR"), "/data/sadie-h7.sofa")).unwrap()
    })
}

fn measured_directions() -> Vec<Direction> {
    let profile = h7();
    assert_eq!(profile.measured_areas().len(), 2818);
    profile.directions()[..profile.measured_areas().len()]
        .iter()
        .copied()
        .map(Direction::from_sofa)
        .collect()
}

impl Target {
    fn at(cfg: &BinauralConfig, d: Direction) -> Self {
        let a = f64::from(cfg.hybrid.head_radius_m);
        if cfg.hybrid.reference {
            // Independent f64 solution of the specified two-tap analytic shelf.
            // Its measured DC slope already contributes part of the Kuhn delay.
            let common = 0.04 * d.el.to_radians().sin()
                + 0.025 * d.el.to_radians().cos() * (d.az - d.yaw).to_radians().cos();
            let shelf = [common + d.side() / 4., common - d.side() / 4.];
            let filters = vec![shelf.map(|s| 0.5f64.sqrt() + s), shelf.map(|s| -s)];
            let [l, r] = delay(&filters);
            let propagation = FS * 3. * a * d.side() / 343. - (r - l);
            return Self {
                filters,
                propagation,
            };
        }
        // Read the actual asset separately from the engine's built-in cache.
        // This oracle measures rendering against the *prepared* H7 transfer.
        // Raw HRIR dispersion and preprocessing accuracy belong to DTF tests.
        Self::from_profile(cfg, d, h7())
    }

    fn from_profile(cfg: &BinauralConfig, d: Direction, profile: &Profile) -> Self {
        let mut l = vec![0.; profile.min_phase_taps()];
        let mut r = l.clone();
        let itd = profile.lookup_dtf_min_phase(
            (d.az - d.yaw).to_radians() as f32,
            d.el.to_radians() as f32,
            cfg.hybrid.head_radius_m,
            &mut l,
            &mut r,
        );
        let filters = l
            .into_iter()
            .zip(r)
            .map(|(a, b)| [a.into(), b.into()])
            .collect();
        Self {
            filters,
            propagation: f64::from(itd) * FS,
        }
    }

    fn transfer(&self, hz: f64) -> Phasor {
        let mut h = response(&self.filters, hz);
        for (ear, sign) in h.iter_mut().zip([-1., 1.]) {
            *ear *= C::from_polar(
                1.,
                -TAU * hz / FS * (CENTRE + 0.5 * sign * self.propagation),
            );
        }
        h
    }
}

fn unwrap(previous: f64, phase: f64) -> f64 {
    phase + TAU * ((previous - phase) / TAU).round()
}

fn complex_pair(cos: Stereo, sin: Stereo) -> Phasor {
    std::array::from_fn(|ear| C::new(cos[ear], sin[ear]))
}

fn tones(hz: f64, len: usize) -> [Vec<f32>; 2] {
    let mut x = [Vec::with_capacity(len), Vec::with_capacity(len)];
    for i in 0..len {
        let (s, c) = (TAU * hz * i as f64 / FS).sin_cos();
        x[0].push(c as f32);
        x[1].push(s as f32);
    }
    x
}

// Keep two intermediate frequencies to unwrap genuine 1500 Hz lags longer
// than one period. ITD is right arrival minus left, so arg(L conj R) > 0
// for a source to the left at low frequency.
pub fn g3(cfg: &BinauralConfig, dense: bool) -> bool {
    g3_grid(cfg, directions(dense))
}

fn g3_grid(cfg: &BinauralConfig, grid: Vec<Direction>) -> bool {
    println!(
        "G3 analytic={} order={} angular_positions={}",
        cfg.hybrid.reference,
        cfg.hybrid.hoa_order,
        grid.len()
    );
    const SPAN: usize = 8 * N;
    let mut p = Probe::new(cfg, N, true);
    let mut tonal: [Worst; 4] = Default::default();
    let mut pink: [Worst; 4] = Default::default();
    let mut fft = FftPlanner::new();
    let noise = pink_band(&mut fft);
    let signals = LF.map(|hz| tones(hz, 4 * SPAN));
    for (index, d) in grid.into_iter().enumerate() {
        if index > 0 && index.is_multiple_of(256) {
            println!("G3 completed {index} directions");
        }
        let target = Target::at(cfg, d);
        let side = d.side();
        let mut measured_phase = vec![0.; 4 * SPAN];
        let mut expected_phase = 0.;
        for (hz, signal) in LF.into_iter().zip(&signals) {
            let scale = 1e6 / (TAU * hz);
            let [l, r] = target.transfer(hz);
            expected_phase = unwrap(expected_phase, (l * r.conj()).arg());
            if cfg.hybrid.reference && hz <= 100. {
                let kuhn = 3e6 * f64::from(cfg.hybrid.head_radius_m) * side / 343.;
                assert!((kuhn - expected_phase * scale).abs() < 1.);
            }
            let [cos, sin] = signal.each_ref().map(|x| {
                p.restart(true);
                let mut y = Vec::with_capacity(x.len());
                for (i, segment) in x.chunks_exact(SPAN).enumerate() {
                    let direct = i == 0 || i == 3;
                    p.route(direct);
                    y.extend(p.run(d, segment));
                    p.verify(direct);
                }
                y
            });
            for i in SPAN / 2..cos.len() {
                let [l, r] = complex_pair(cos[i], sin[i]);
                assert!(
                    l.norm().min(r.norm()) > 1e-5,
                    "silent ear {d:?} hz={hz} sample={i}"
                );
                let phase = unwrap(measured_phase[i], (l * r.conj()).arg());
                measured_phase[i] = phase;
                let observed = phase * scale;
                if hz < 200. && side.abs() >= 0.45 {
                    assert!(
                        observed * side > 0.,
                        "collapsed or reversed bass {d:?} hz={hz} sample={i} us={observed}"
                    );
                }
                let expected = expected_phase * scale;
                tonal[i / SPAN].record((observed - expected).abs(), || {
                    format!(
                        "{d:?} hz={hz} sample={} observed_us={observed:.4} target_us={expected:.4}",
                        i % SPAN
                    )
                });
            }
        }
        test_pink(&mut p, d, &target, &noise, &mut fft, &mut pink);
    }
    let mut pass = true;
    for i in 0..4 {
        pass &= tonal[i].check(&format!("G3 {} tone_itd_error_us", PATHS[i]), 20.);
        pass &= pink[i].check(&format!("G3 {} octave_pink_itd_error_us", PATHS[i]), 20.);
    }
    pass
}

// One seeded, periodic 1/f power spectrum. Resolve individual octaves in
// analysis. The 4 Hz bin spacing gives at least four bins at the low edge.
const PERIOD: usize = 12_000;
const BINS: std::ops::RangeInclusive<usize> = 8..=375;

fn pink_band(fft: &mut FftPlanner<f64>) -> Vec<f32> {
    let mut seed = 0x7a_41_29u32;
    let mut x = vec![C::default(); PERIOD];
    for k in BINS {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        x[k] = C::from_polar(
            0.08 / (k as f64).sqrt(),
            TAU * f64::from(seed) / f64::from(u32::MAX),
        );
        x[PERIOD - k] = x[k].conj();
    }
    fft.plan_fft_inverse(PERIOD).process(&mut x);
    x.into_iter().map(|v| v.re as f32).collect()
}

fn test_pink(
    p: &mut Probe,
    d: Direction,
    target: &Target,
    noise: &[f32],
    fft: &mut FftPlanner<f64>,
    out: &mut [Worst; 4],
) {
    let mut burst = vec![0.; PERIOD];
    for i in 0..FADE {
        let edge = i.min(FADE - 1 - i).min(96);
        burst[i] = noise[i] * (FRAC_PI_2 * edge as f64 / 96.).sin().powi(2) as f32;
    }
    let expected: Vec<_> = BINS
        .map(|k| {
            let [l, r] = target.transfer(4. * k as f64);
            (l * r.conj()).arg()
        })
        .collect();
    for (i, worst) in out.iter_mut().enumerate() {
        let direct = i < 2;
        p.restart(direct);
        let y = if i % 2 == 0 {
            p.run(d, noise);
            p.run(d, noise)
        } else {
            // On a transition, excite ONLY the 60 ms handoff. Include every
            // delayed sample on both sides. Steady data must not mask a dip.
            p.run(d, &vec![0.; 6 * N]);
            p.verify(direct);
            p.route(!direct);
            let y = p.run(d, &burst);
            assert!(y[FADE + 960..].iter().flatten().all(|v| v.abs() < 1e-6));
            y
        };
        p.verify(if i % 2 == 0 { direct } else { !direct });
        let [l, r] = [0, 1].map(|ear| {
            let mut values: Vec<_> = y.iter().map(|v| C::new(v[ear], 0.)).collect();
            fft.plan_fft_forward(PERIOD).process(&mut values);
            values
        });
        for center in LF {
            let mut weight = 0.;
            let mut error = 0.;
            let mut bins = 0;
            for (k, &ipd) in BINS.zip(&expected) {
                let hz = 4. * k as f64;
                if hz < center / 2f64.sqrt() || hz > center * 2f64.sqrt() {
                    continue;
                }
                let xy = l[k] * r[k].conj();
                // RMS of the per-bin phase delay residual, weighted by the
                // observed cross-power. No cancellation of opposite errors.
                let delta = (unwrap(ipd, xy.arg()) - ipd) * 1e6 / (TAU * hz);
                error += xy.norm() * delta * delta;
                weight += xy.norm();
                bins += 1;
            }
            assert!(bins >= 4 && weight > 1e-6);
            worst.record((error / weight).sqrt(), || {
                format!("{d:?} centre_hz={center} bins={bins}")
            });
        }
    }
}

// f64::max replaces a NaN with its other operand. Validate before
// applying the log floor so silent references cannot appear as -300 dB.
fn relative_power_db(error: f64, reference: f64) -> f64 {
    assert!(error.is_finite() && error >= 0.);
    assert!(
        reference.is_finite() && reference > 0.,
        "missing reference power"
    );
    10. * (error / reference).max(1e-30).log10()
}

#[cfg(test)]
#[test]
#[should_panic(expected = "missing reference power")]
fn silent_carrier_is_not_zero_distortion() {
    relative_power_db(0., 0.);
}

fn mean(v: Stereo) -> f64 {
    (v[0] + v[1]) * 0.5
}

// At DC the analytic reference has only order-zero and order-one shelf
// slopes. The opposed propagation delays cancel in their ear mean, leaving
// an independent measurement of transport in A and B. With measured H7,
// report the residual relative to *its* DTF and the actual ear-mean delay
// difference separately. A DTF can have a very steep slope at a pinna null.
fn spectrum_and_delay(ir: &[Stereo], hz: f64) -> (Phasor, f64) {
    // Exact -d arg(H)/d omega without differencing or phase wrapping.
    let z = C::from_polar(1., -TAU * hz / FS);
    let mut h = [C::default(); 2];
    let mut moment = h;
    for (i, frame) in ir.iter().enumerate().rev() {
        for ear in 0..2 {
            h[ear] = h[ear] * z + frame[ear];
            moment[ear] = moment[ear] * z + frame[ear] * i as f64;
        }
    }
    (
        h,
        mean(std::array::from_fn(|ear| (moment[ear] / h[ear]).re)),
    )
}

// After coherent normalization, cos/sin weights lie on the line joining
// the two complex transfer functions. Its distance to the origin predicts
// stationary cancellation. The moving test measures the finite fade.
fn cancellation(a: C, b: C) -> f64 {
    let change = b - a;
    let u = (-(a * change.conj()).re / change.norm_sqr().max(1e-30)).clamp(0., 1.);
    let minimum = (a + change * u).norm_sqr();
    10. * (a.norm_sqr().min(b.norm_sqr()).max(1e-30) / minimum.max(1e-30)).log10()
}

#[derive(Clone, Copy, PartialEq)]
enum Bands {
    Regular,
    Between,
    Grid,
    DenseGrid,
    FiveHz,
}

impl Bands {
    fn step(self) -> usize {
        match self {
            Self::Regular => 500,
            Self::Between | Self::Grid => 50,
            Self::DenseGrid => 25,
            Self::FiveHz => 5,
        }
    }

    fn frequencies(self) -> impl Iterator<Item = usize> {
        (2000..=16000)
            .step_by(self.step())
            .filter(move |&hz| self != Self::Between || hz % 500 != 0)
    }
}

pub fn transport(cfg: &BinauralConfig, full_grid: bool) -> bool {
    let bands = Bands::Regular;
    let mut p = Probe::new(cfg, N, true);
    let mut direct = Worst::default();
    let mut bus = Worst::default();
    let mut dc = Worst::default();
    let mut lf = Worst::default();
    let mut phase_lf = Worst::default();
    let mut hf = Worst::default();
    let mut itd = [Worst::default(), Worst::default()];
    let mut cancellation_peak = Worst::default();
    let mut at_risk = 0usize;
    let angles = if full_grid && !cfg.hybrid.reference {
        measured_directions()
    } else {
        directions(full_grid)
    };
    let kind = if cfg.hybrid.reference {
        "analytic_transport"
    } else {
        "H7_DTF_reference"
    };
    println!(
        "G4 angular_positions={} reference={kind} origin={CENTRE} frames HF_step_Hz={} frequencies={}",
        angles.len(),
        bands.step(),
        bands.frequencies().count()
    );
    for d in angles {
        let target = Target::at(cfg, d);
        let [a, b] = [true, false].map(|direct| p.impulse(d, direct, None));
        let reference = mean(delay(&target.filters));
        let ta = mean(delay(&a)) - reference;
        let tb = mean(delay(&b)) - reference;
        direct.record((ta - CENTRE).abs(), || format!("{d:?} A={ta:.6}"));
        bus.record((tb - CENTRE).abs(), || format!("{d:?} B={tb:.6}"));
        dc.record((ta - tb).abs(), || format!("{d:?} A={ta:.5} B={tb:.5}"));
        let mut phases = [0.; 3];
        let mut common = [0.; 2];
        for hz in LF
            .into_iter()
            .chain(bands.frequencies().map(|hz| hz as f64))
        {
            let (ha, ga) = spectrum_and_delay(&a, hz);
            let (hb, gb) = spectrum_and_delay(&b, hz);
            let worst = if hz <= 1500. { &mut lf } else { &mut hf };
            worst.record((ga - gb).abs(), || {
                format!("{d:?} hz={hz} A={ga:.5} B={gb:.5}")
            });
            if hz <= 1500. {
                for (phase, [l, r]) in phases.iter_mut().zip([ha, hb, target.transfer(hz)]) {
                    assert!(
                        l.norm().min(r.norm()) > 1e-6,
                        "missing ear at {d:?}, {hz} Hz"
                    );
                    *phase = unwrap(*phase, (l * r.conj()).arg());
                }
                let [a, b, expected] = phases.map(|phi| phi * 1e6 / (TAU * hz));
                for (phase, (x, y)) in common.iter_mut().zip(ha.into_iter().zip(hb)) {
                    *phase = unwrap(*phase, (x * y.conj()).arg());
                }
                let samples = mean(common) * FS / (TAU * hz);
                phase_lf.record(samples.abs(), || {
                    format!("{d:?} hz={hz} signed_samples={samples:.6}")
                });
                for (worst, actual) in itd.iter_mut().zip([a, b]) {
                    worst.record((actual - expected).abs(), || {
                        format!("{d:?} hz={hz} us={actual:.5} target={expected:.5}")
                    });
                }
            }
            if hz >= 2000. {
                for (ear, (a, b)) in ha.into_iter().zip(hb).enumerate() {
                    let loss = cancellation(a, b);
                    at_risk += usize::from(loss >= 1.5);
                    cancellation_peak.record(loss, || {
                        format!(
                            "{d:?} hz={hz} ear={ear} phase_deg={:.4} A_dB={:.3} B_dB={:.3}",
                            (a * b.conj()).arg().to_degrees(),
                            20. * a.norm().log10(),
                            20. * b.norm().log10()
                        )
                    });
                }
            }
        }
    }
    println!(
        "G4 static_without_bridge_cancellation_dB={:.4} ge_1.5dB={at_risk}/{} {}",
        cancellation_peak.value, cancellation_peak.n, cancellation_peak.input
    );
    if !cfg.hybrid.reference {
        println!(
            "G4 transport measured only stationary endpoints. Run --suite handoff-risk --dense for both corrected directions and actual cancellation probes."
        );
    }
    // The derivative of acoustic phase can diverge at spectral zeros. Keep
    // its raw maxima and signs visible, separate from the path time origin
    // and low-frequency phase alignment tested below.
    for (band, observed) in [("LF", lf), ("HF", hf)] {
        println!(
            "G4 observed_{band}_group_delay_difference_samples max={:.7} n={} {}",
            observed.value, observed.n, observed.input
        );
    }
    itd[0].check("G3 A_impulse_ITD_error_us", 20.)
        & itd[1].check("G3 B_impulse_ITD_error_us", 20.)
        & direct.check(&format!("G4 {kind} A_origin_error_samples"), 0.05)
        & bus.check(&format!("G4 {kind} B_origin_error_samples"), 0.05)
        & dc.check("G4 actual_common_DC_difference_samples", 0.05)
        & phase_lf.check("G4 actual_common_LF_phase_delay_difference_samples", 0.05)
}

// Public-signal identification of an orientation-specific piecewise-linear
// transition. We only assume its input parameterization and zero endpoints.
// The synthesizer's private filters and internal state are never inspected.
const TRAINING_SUPPORT: usize = 480;
const VALIDATE_AT: [usize; 15] = [
    0,
    31,
    80,
    127,
    239,
    479,
    960,
    1439,
    1631,
    1850,
    1919,
    2399,
    2699,
    FADE - 2,
    FADE - 1,
];
fn dry_weights(at: usize, from_a: bool) -> Stereo {
    let t = ((at + 1) as f64 / FADE as f64).min(1.);
    let (new, old) = (FRAC_PI_2 * quintic(t)).sin_cos();
    let sum = old + new;
    if from_a {
        [old / sum, new / sum]
    } else {
        [new / sum, old / sum]
    }
}
#[derive(Clone, Copy, Default)]
struct MixPoint {
    left: usize,
    alpha: f64,
}
impl MixPoint {
    fn from_weight(w: f64, count: usize) -> Self {
        // Input coordinates are rounded once by the f32 renderer before
        // multiplying by the number of intervals. The oracle uses f64 for
        // all subsequent linear algebra and validation.
        let x = f64::from((w as f32) * (count as f32));
        let left = (x as usize).min(count - 1);
        Self {
            left,
            alpha: x - left as f64,
        }
    }
}
struct RoutePlan {
    training: Vec<usize>,
    check: Vec<usize>,
    groups: Vec<Vec<(usize, usize)>>,
    factors: Vec<[f64; 3]>,
    timeline: Vec<MixPoint>,
}
impl RoutePlan {
    fn new(count: usize, from_a: bool) -> Self {
        let times: Vec<_> = (0..FADE).map(|t| dry_weights(t, from_a)[1]).collect();
        let nearest = |v: f64, skip: &[usize]| {
            (0..FADE)
                .filter(|t| !skip.contains(t))
                .min_by(|&a, &b| (times[a] - v).abs().total_cmp(&(times[b] - v).abs()))
                .unwrap()
        };
        let mut training = vec![usize::MAX; count + 1];
        for (k, dst) in training.iter_mut().enumerate().take(count).skip(1) {
            *dst = nearest(k as f64 / count as f64, &VALIDATE_AT);
        }
        let mut check = VALIDATE_AT.to_vec();
        check.extend((0..count).map(|i| nearest((i as f64 + 0.5) / count as f64, &training)));
        check.sort_unstable();
        check.dedup();
        assert!(check.iter().all(|at| !training.contains(at)));
        let mut pairs: Vec<_> = (1..count).map(|i| (training[i], i)).collect();
        pairs.sort_unstable();
        let mut groups: Vec<Vec<(usize, usize)>> = Vec::new();
        for (at, i) in pairs {
            if let Some(row) = groups
                .iter_mut()
                .find(|row| at - row.last().unwrap().0 >= TRAINING_SUPPORT)
            {
                row.push((at, i));
            } else {
                groups.push(vec![(at, i)]);
            }
        }
        // One nearest non-validation sample per interior knot. The resulting
        // observation equation is tridiagonal and strictly diagonally dominant.
        let timeline: Vec<_> = times
            .iter()
            .map(|&w| MixPoint::from_weight(w, count))
            .collect();
        let mut factors = vec![[0.; 3]; count + 1];
        for k in 1..count {
            let pos = timeline[training[k]];
            let difference = (pos.left as f64 + pos.alpha) - k as f64;
            assert!(
                difference.abs() < 0.45,
                "insufficient temporal resolution at knot {k}"
            );
            let lower = (-difference).max(0.);
            let diagonal = 1. - difference.abs();
            let upper = difference.max(0.);
            let inv = 1. / (diagonal - lower * factors[k - 1][2]);
            factors[k] = [lower, inv, upper * inv];
        }
        Self {
            training,
            check,
            groups,
            factors,
            timeline,
        }
    }

    // Solve all taps and both ears together. Endpoints stay fixed at zero.
    fn solve(&self, rows: &mut [Vec<Stereo>]) {
        for k in 1..self.training.len() - 1 {
            let [lower, inv, _] = self.factors[k];
            let (left, right) = rows.split_at_mut(k);
            for (value, &previous) in right[0]
                .iter_mut()
                .flatten()
                .zip(left[k - 1].iter().flatten())
            {
                *value = (*value - lower * previous) * inv;
            }
        }
        for k in (1..self.training.len() - 1).rev() {
            let upper = self.factors[k][2];
            let (left, right) = rows.split_at_mut(k + 1);
            for (value, &next) in left[k].iter_mut().flatten().zip(right[0].iter().flatten()) {
                *value -= upper * next;
            }
        }
    }
}
struct GlidePlan {
    count: usize,
    route: [RoutePlan; 2],
}
impl GlidePlan {
    fn intervals(cfg: &BinauralConfig) -> usize {
        if cfg.hybrid.reference {
            // One line between the two dry endpoints, no interior nodes.
            1
        } else {
            match cfg.hybrid.decoder {
                DecoderMode::BiMagLs => 16,
                DecoderMode::MagLsPc => 48,
            }
        }
    }
    fn new(count: usize) -> Self {
        assert!(matches!(count, 1 | 16 | 48 | 64));
        let route = [true, false].map(|from_a| RoutePlan::new(count, from_a));
        Self { count, route }
    }
    fn identify(&self, p: &mut Probe, d: Direction, a: &[Stereo], b: &[Stereo]) -> Glide {
        [true, false].map(|from_a| KnotBank::identify(self, p, d, from_a, a, b, false))
    }
}

struct KnotBank {
    c: Vec<Vec<Stereo>>,
    outside: f64,
}
type Glide = [KnotBank; 2];
impl KnotBank {
    fn identify(
        plan: &GlidePlan,
        p: &mut Probe,
        d: Direction,
        from_a: bool,
        a: &[Stereo],
        b: &[Stereo],
        single: bool,
    ) -> Self {
        let count = plan.count;
        let route = &plan.route[usize::from(!from_a)];
        // Reuse the same engine for all pulses. A separate single-pulse
        // reference retains the full residence pre-roll.
        let single_groups;
        let groups = if single {
            single_groups = (1..count)
                .map(|k| vec![(route.training[k], k)])
                .collect::<Vec<_>>();
            &single_groups
        } else {
            &route.groups
        };
        let mut rows = vec![vec![[0.; 2]; TRAINING_SUPPORT]; count + 1];
        let mut outside = 0.0_f64;
        let n = p.cfg.block_frames;
        for group in groups {
            p.restart(from_a);
            p.run(
                d,
                &vec![0.; if single { FADE.next_multiple_of(n) } else { n }],
            );
            p.verify(from_a);
            p.route(!from_a);
            let length = (group.last().unwrap().0 + a.len()).next_multiple_of(n);
            let mut input = vec![0.; length];
            for &(at, _) in group {
                input[at] = 1.;
            }
            let mut y = p.run(d, &input);
            p.verify(!from_a);
            for &(at, _) in group {
                let [wa, wb] = dry_weights(at, from_a);
                for (i, (l, r)) in a.iter().zip(b).enumerate() {
                    for ear in 0..2 {
                        y[at + i][ear] -= wa * l[ear] + wb * r[ear];
                    }
                }
            }
            for &(at, k) in group {
                let selected = &mut y[at..at + TRAINING_SUPPORT];
                rows[k].copy_from_slice(selected);
                selected.fill([0.; 2]);
            }
            outside = y.iter().flatten().fold(outside, |m, x| m.max(x.abs()));
        }
        route.solve(&mut rows);
        Self { c: rows, outside }
    }
    fn tap(&self, pos: MixPoint, n: usize) -> Stereo {
        if n >= TRAINING_SUPPORT {
            return [0.; 2];
        }
        let l = self.c[pos.left][n];
        let r = self.c[pos.left + 1][n];
        [0, 1].map(|e| l[e] + pos.alpha * (r[e] - l[e]))
    }
}

pub fn alignment(cfg: &BinauralConfig, dense: bool) -> bool {
    alignment_for(cfg, dense, GlidePlan::intervals(cfg))
}

fn alignment_for(cfg: &BinauralConfig, dense: bool, count: usize) -> bool {
    let plan = GlidePlan::new(count);
    println!(
        "G4 alignment intervals={count} decoder={:?} analytic={}",
        cfg.hybrid.decoder, cfg.hybrid.reference
    );
    let mut p = Probe::new(cfg, N, true);
    let mut migration = Worst::default();
    let mut mismatch = Worst::default();
    let mut leakage = Worst::default();
    let mut tail = Worst::default();
    let mut quiet = Worst::default();
    let mut unmix = Worst::default();
    let mut energy = Worst::default();
    let mut phase_drift = Worst::default();
    let mut itd_drift = Worst::default();
    let mut above_band = [[false; 2]; 2];
    let mut refinement = [[0.; 2]; 2];
    let mut actual_leakage = Worst::default();
    for (index, d) in directions(dense).into_iter().enumerate() {
        let [a, b] = [true, false].map(|route| p.impulse(d, route, None));
        let banks = plan.identify(&mut p, d, &a, &b);
        let target = Target::at(cfg, d);
        let freqs: Vec<_> = LF.iter().map(|&f| target.transfer(f)).collect();
        for (route, bank) in banks.iter().enumerate() {
            let from_a = route == 0;
            let spec = &plan.route[route];
            quiet.record(bank.outside, || format!("{d:?} from_a={from_a}"));
            if !cfg.hybrid.reference && index == 0 {
                let one = KnotBank::identify(&plan, &mut p, d, from_a, &a, &b, true);
                quiet.record(one.outside, || format!("{d:?} single from_a={from_a}"));
                for (k, (packed, isolated)) in bank.c.iter().zip(&one.c).enumerate() {
                    let diff = packed
                        .iter()
                        .flatten()
                        .zip(isolated.iter().flatten())
                        .map(|(a, b)| (a - b).abs())
                        .fold(0., f64::max);
                    unmix.record(diff, || format!("{d:?} from_a={from_a} knot={k}"));
                }
            }
            for (k, knot) in bank.c.iter().enumerate().skip(1).take(plan.count - 1) {
                let level = knot.iter().flatten().map(|x| x * x).sum::<f64>();
                // A 16-interval linear response also fits on 48 and 64
                // intervals. Report the distinguishable fine structure,
                // without claiming to infer the internal knot count.
                if count > 16 {
                    let stride = count / 16;
                    let lo = k / stride * stride;
                    if lo != k {
                        let u = (k - lo) as f64 / stride as f64;
                        for (n, value) in knot.iter().enumerate() {
                            for (ear, &v) in value.iter().enumerate() {
                                let interpolated =
                                    bank.c[lo][n][ear] * (1. - u) + bank.c[lo + stride][n][ear] * u;
                                refinement[route][0] += (v - interpolated).powi(2);
                            }
                        }
                        refinement[route][1] += level;
                    }
                }
                for hz in [2000., 4000., 8000., 12000., 16000.] {
                    for (ear, z) in response(knot, hz).into_iter().enumerate() {
                        above_band[route][ear] |= z.norm() > 1e-4;
                    }
                }
                energy.record(10. * level.max(1e-30).log10(), || {
                    format!("{d:?} from_a={from_a} knot={k}")
                });
                for hz in (0..=60).map(|k| f64::from(k) * 25.).chain(LF) {
                    for (ear, h) in response(knot, hz).into_iter().enumerate() {
                        leakage.record(20. * h.norm().max(1e-15).log10(), || {
                            format!("{d:?} from_a={from_a} knot={k} hz={hz} ear={ear}")
                        });
                    }
                }
            }
            for &at in &spec.check {
                let y = p.impulse(d, from_a, Some(at));
                let [wa, wb] = dry_weights(at, from_a);
                let mut reference: Vec<Stereo> = a
                    .iter()
                    .zip(&b)
                    .map(|(x, v)| [0, 1].map(|e| wa * x[e] + wb * v[e]))
                    .collect();
                let context = || format!("{d:?} from_a={from_a} sample={at}");
                migration.record((mean(delay(&y)) - mean(delay(&reference))).abs(), context);
                // Estimate the correction independently at each held-out
                // instant, including the zero-correction analytic control.
                let residue: Vec<Stereo> = y
                    .iter()
                    .zip(&reference)
                    .map(|(y, r)| [y[0] - r[0], y[1] - r[1]])
                    .collect();
                for hz in std::iter::once(0.).chain(LF) {
                    for (ear, z) in response(&residue, hz).into_iter().enumerate() {
                        actual_leakage.record(20. * z.norm().max(1e-15).log10(), || {
                            format!("{d:?} from_a={from_a} at={at} hz={hz} ear={ear}")
                        });
                    }
                }
                for (i, x) in reference.iter_mut().enumerate() {
                    let corr = bank.tap(spec.timeline[at], i);
                    x[0] += corr[0];
                    x[1] += corr[1];
                }
                let mut delta = 0.;
                let mut signal = 0.;
                for (i, (x, z)) in y.iter().zip(&reference).enumerate() {
                    for ear in 0..2 {
                        let v = (x[ear] - z[ear]).abs();
                        delta += v * v;
                        signal += z[ear] * z[ear];
                        if i >= TRAINING_SUPPORT {
                            tail.record(v, context);
                        }
                    }
                }
                mismatch.record(relative_power_db(delta, signal), context);
                for (hz, h) in LF.into_iter().zip(&freqs) {
                    let v = response(&y, hz);
                    let q = [0, 1].map(|e| (v[e] / h[e]).arg() * FS / (TAU * hz));
                    phase_drift.record(mean(q).abs(), || {
                        format!("{d:?} from_a={from_a} at={at} hz={hz}")
                    });
                    itd_drift.record((q[0] - q[1]).abs() * 1e6 / FS, || {
                        format!("{d:?} from_a={from_a} at={at} hz={hz}")
                    });
                }
            }
        }
    }
    if !cfg.hybrid.reference {
        assert!(
            above_band.into_iter().flatten().all(|seen| seen),
            "missing high-band correction in a route or ear"
        );
        println!(
            "G4 observed knot energy max_dB={:.5} n={} {}",
            energy.value, energy.n, energy.input
        );
    }
    if count > 16 {
        for (path, [delta, power]) in ["A->B", "B->A"].into_iter().zip(refinement) {
            let db = 10. * (delta / power.max(1e-30)).max(1e-30).log10();
            println!("G4 {path} correction_vs_16_interval_fit_dB={db:.6}");
        }
    }
    let mut pass = if unmix.n > 0 {
        unmix.check("G4 isolated_vs_packed_knot_abs", 1e-6)
    } else {
        true
    };
    pass &= migration.check("G4 migration_extra_delay_samples", 0.05);
    pass &= mismatch.check("G4 migration_waveform_residual_dB", -90.);
    if !cfg.hybrid.reference {
        pass &= leakage.check("G4 glide_knot_LF_leakage_dB", -90.);
    }
    pass &= actual_leakage.check("G4 migration_LF_leakage_dB", -90.);
    pass &= tail.check("G4 glide_tail_residual_abs", 1e-6);
    pass &= quiet.check("G4 glide_unmodelled_residual_abs", 1e-6);
    pass &= phase_drift.check("G4 glide_heldout_LF_phase_samples", 0.05);
    pass &= itd_drift.check("G3 glide_heldout_ITD_us", 20.);
    pass
}

pub fn splits(cfg: &BinauralConfig) -> bool {
    let d = Direction::new(-43., 17.);
    let mut base = Probe::new(cfg, N, true);
    let mut residual = Worst::default();
    let mut timing = Worst::default();
    for n in [1, 31, 127, 251, 1003, 4096] {
        let mut split = Probe::new(cfg, n, true);
        for direct in [true, false] {
            for at in [None, Some(FADE / 2 - 1), Some(FADE - 2)] {
                let a = base.impulse(d, direct, at);
                let b = split.impulse(d, direct, at);
                let delta = a
                    .iter()
                    .flatten()
                    .zip(b.iter().flatten())
                    .map(|(x, y)| (x - y).powi(2))
                    .sum::<f64>();
                let power = a.iter().flatten().map(|v| v * v).sum::<f64>();
                residual.record(relative_power_db(delta, power), || {
                    format!("n={n} from_a={direct} sample={at:?}")
                });
                let drift = (mean(delay(&a)) - mean(delay(&b))).abs();
                timing.record(drift, || format!("n={n} from_a={direct} sample={at:?}"));
            }
        }
    }
    residual.check("G4 block_split_residual_dB", -90.)
        & timing.check("G4 block_split_drift_samples", 0.05)
}

#[derive(Clone, Copy, Debug)]
enum Sweep {
    Horizontal,
    Median,
    HeadTurn,
    Handoff(Direction),
}

impl Sweep {
    fn positions(self, block: usize) -> Vec<Direction> {
        let grid = |extent: f64, speed: f64| {
            let n = (extent * FS / (speed * block as f64)).ceil() as usize;
            (0..=n).map(move |i| extent * i as f64 / n as f64)
        };
        match self {
            Self::Horizontal => grid(360., 150.).map(|az| Direction::new(az, 0.)).collect(),
            Self::Median => grid(135., 150.)
                .map(|el| Direction::new(0., el - 45.))
                .collect(),
            Self::HeadTurn => grid(180., 540.)
                .map(|a| Direction {
                    yaw: a - 90.,
                    ..Default::default()
                })
                .collect(),
            Self::Handoff(d) => vec![d; (FADE + 960).div_ceil(block) + 1],
        }
    }
}

fn frozen_response(p: &mut Probe, d: Direction, direct: bool) -> Vec<Stereo> {
    // A stationary, identity-pose source at the independently computed
    // head-relative angle is the reference, even during a fast head turn.
    p.impulse(Direction::new(d.az - d.yaw, d.el), direct, None)
}

#[derive(Clone, Copy)]
struct Neighbour {
    nominal: Stereo,
    doppler: Stereo,
}

// The independent profile reports the physical propagation slope. Use it
// only as a Doppler diagnostic. The pass/fail comparison uses the input Hz.
fn slope(cfg: &BinauralConfig, pair: &[Direction], n: usize, direct: bool) -> f64 {
    let propagation = |d: Direction| {
        if direct || (!cfg.hybrid.reference && cfg.hybrid.decoder == DecoderMode::BiMagLs) {
            Target::at(cfg, d).propagation
        } else if cfg.hybrid.decoder == DecoderMode::BiMagLs {
            2. * d.side() * f64::from(cfg.hybrid.head_radius_m) * FS / 343.
        } else {
            0.
        }
    };
    (propagation(pair[1]) - propagation(pair[0])) * 0.5 / n as f64
}

// Three frozen poses can miss a stationary pinna notch narrower than a
// degree. For any 1 ms window within 1 dB of the limit, sample 33 poses
// and refine both sides of the minimum at 1/256 of the angular interval.
// The original three poses remain in this grid, so its minimum cannot rise.
// A window already below 0.5 dB is therefore a conservative pass.
fn fine_neighbour(
    p: &mut Probe,
    pair: &[Direction],
    n: usize,
    direct: bool,
    hz: f64,
    ear: usize,
) -> Stereo {
    let slope = slope(&p.cfg, pair, n, direct);
    let shifted = hz * (1. + [1., -1.][ear] * slope);
    let mut powers = [f64::INFINITY; 2];
    let mut centres = [0usize; 2];
    let mut sample = |i: usize, centres: &mut [usize; 2]| {
        let u = i as f64 / 256.;
        let angle = |d: Direction| d.az - d.yaw;
        let a = angle(pair[0]) * (1. - u) + angle(pair[1]) * u;
        let e = pair[0].el * (1. - u) + pair[1].el * u;
        let ir = p.impulse(Direction::new(a, e), direct, None);
        for (k, f) in [hz, shifted].into_iter().enumerate() {
            let v = response(&ir, f)[ear].norm_sqr();
            if v < powers[k] {
                powers[k] = v;
                centres[k] = i;
            }
        }
    };
    for i in (0..=256).step_by(8) {
        sample(i, &mut centres);
    }
    let original = centres;
    for (k, c) in original.into_iter().enumerate() {
        if k == 1 && c == original[0] {
            continue;
        }
        for i in c.saturating_sub(7)..=(c + 7).min(256) {
            if i % 8 != 0 {
                sample(i, &mut centres);
            }
        }
    }
    powers
}

fn sweep_references(
    p: &mut Probe,
    n: usize,
    direct: bool,
    positions: &[Direction],
    freq: &[f64],
    switch: bool,
) -> Vec<Vec<Neighbour>> {
    let mut ir = frozen_response(p, positions[0], direct);
    if switch {
        let second = frozen_response(p, positions[0], !direct);
        let endpoints: Vec<_> = freq
            .iter()
            .map(|&hz| {
                let a = response(&ir, hz);
                let b = response(&second, hz);
                let nominal = std::array::from_fn(|e| a[e].norm_sqr().min(b[e].norm_sqr()));
                Neighbour {
                    nominal,
                    doppler: nominal,
                }
            })
            .collect();
        return vec![endpoints; positions.len() - 1];
    }
    let mut reference = Vec::new();
    for pair in positions.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let midpoint = Direction {
            az: (a.az + b.az) * 0.5,
            el: (a.el + b.el) * 0.5,
            yaw: (a.yaw + b.yaw) * 0.5,
        };
        let mid = frozen_response(p, midpoint, direct);
        let next = frozen_response(p, b, direct);
        // Diagnostic only. A delay ramp before the filter moves the local
        // carrier across its pinna notch. Do not suppress the nominal test.
        let slope = slope(&p.cfg, pair, n, direct);
        let lower = |hz: f64| {
            let mut power = [f64::INFINITY; 2];
            for kernel in [&ir, &mid, &next] {
                let h = response(kernel, hz);
                for (v, x) in power.iter_mut().zip(h) {
                    *v = v.min(x.norm_sqr());
                }
            }
            power
        };
        reference.push(
            freq.iter()
                .map(|&hz| {
                    let nominal = lower(hz);
                    let doppler = if slope == 0. {
                        nominal
                    } else {
                        [lower(hz * (1. + slope))[0], lower(hz * (1. - slope))[1]]
                    };
                    Neighbour { nominal, doppler }
                })
                .collect(),
        );
        ir = next;
    }
    reference
}
fn sweep_signal(
    p: &mut Probe,
    direct: bool,
    positions: &[Direction],
    switch: bool,
    hz: f64,
) -> Vec<Phasor> {
    let n = p.cfg.block_frames;
    let warm = 3840usize.next_multiple_of(n);
    let [a, b] = tones(hz, warm + n * (positions.len() - 1)).map(|x| {
        p.restart(direct);
        let mut y = p.run(positions[0], &x[..warm]);
        p.verify(direct);
        if switch {
            p.route(!direct);
        }
        for (&d, input) in positions[1..].iter().zip(x[warm..].chunks_exact(n)) {
            y.extend(p.block(d, input));
        }
        p.verify(if switch { !direct } else { direct });
        y
    });
    a.into_iter()
        .zip(b)
        .map(|(a, b)| complex_pair(a, b))
        .collect()
}

#[derive(Default)]
struct Motion {
    auditory: motion_erb::Auditory,
    notch: Worst,
    coarse: Worst,
    refinements: usize,
    doppler: Worst,
    instantaneous: Worst,
    edge: Worst,
    interior: Worst,
    thd: Worst,
}

// Minimum demodulated power and first sample of its window. Keep the real
// and imaginary quadratures together so a zero crossing is not a dropout.
fn minimum_window(samples: &[Phasor], ear: usize, len: usize) -> (f64, usize) {
    let mut sum = samples[..len]
        .iter()
        .map(|v| v[ear].norm_sqr())
        .sum::<f64>();
    let mut least = sum;
    let mut start = 0;
    for i in len..samples.len() {
        sum += samples[i][ear].norm_sqr() - samples[i - len][ear].norm_sqr();
        if sum < least {
            least = sum;
            start = i + 1 - len;
        }
    }
    (least / len as f64, start)
}

impl Motion {
    fn measure(
        &mut self,
        p: &mut Probe,
        reference: &mut Probe,
        direct: bool,
        sweep: Sweep,
        freq: &[f64],
        dense: bool,
    ) {
        self.auditory.measure(p, reference, direct, sweep, dense);
        let n = p.cfg.block_frames;
        let positions = sweep.positions(n);
        let switch = matches!(sweep, Sweep::Handoff(_));
        let stationary = sweep_references(reference, n, direct, &positions, freq, switch);
        let warm = 3840usize.next_multiple_of(n);
        for (k, &hz) in freq.iter().enumerate() {
            let y = sweep_signal(p, direct, &positions, switch, hz);
            if hz == 1000. {
                // 1920 samples contain 40 whole periods. Measure H2..H10 in
                // the stationary part only. Doppler sidebands are not THD.
                for ear in 0..2 {
                    let power = |harmonic: usize| {
                        let omega = TAU * hz * harmonic as f64 / FS;
                        y[warm - 1920..warm]
                            .iter()
                            .enumerate()
                            .map(|(i, v)| C::from_polar(v[ear].re, -omega * i as f64))
                            .sum::<C>()
                            .norm_sqr()
                    };
                    let thd = relative_power_db((2..=10).map(power).sum(), power(1));
                    self.thd
                        .record(thd, || format!("{sweep:?} n={n} ear={ear}"));
                }
                // The second difference of a demodulated complex tone removes
                // the normal carrier and constant envelope slope, while
                // exposing abrupt phase, gain or derivative steps at any sample.
                let rot = C::from_polar(1., TAU * hz / FS);
                for i in warm - 1..y.len() - 1 {
                    for (ear, &current) in y[i].iter().enumerate() {
                        let residual = (y[i - 1][ear] * rot - 2. * current
                            + y[i + 1][ear] * rot.conj())
                        .norm();
                        let worst = if (i + 1) % n <= 1 {
                            &mut self.edge
                        } else {
                            &mut self.interior
                        };
                        worst.record(residual, || format!("{sweep:?} n={n} sample={i} ear={ear}"));
                    }
                }
                continue;
            }
            let mut fine = vec![[None; 2]; positions.len() - 1];
            for (step, block) in y[warm..].chunks_exact(n).enumerate() {
                for ear in 0..2 {
                    let reference_power = stationary[step][k].nominal[ear];
                    let describe = || {
                        format!(
                            "{sweep:?} n={n} step={step} {:?} hz={hz} ear={ear}",
                            positions[step + 1]
                        )
                    };
                    let low = block
                        .iter()
                        .map(|v| v[ear].norm_sqr())
                        .fold(f64::INFINITY, f64::min);
                    self.instantaneous.record(
                        10. * (reference_power.max(1e-30) / low.max(1e-30)).log10(),
                        describe,
                    );
                    // Evaluate a sliding 1 ms envelope relative to the weaker
                    // static neighbour. Both real quadratures are included.
                    let len = n.min(48);
                    let (least, _) = minimum_window(block, ear, len);
                    let mut measure = |start: usize, power: f64| {
                        let db = |level: f64| 10. * (level.max(1e-30) / power.max(1e-30)).log10();
                        let mut nominal = reference_power.min(stationary[start][k].nominal[ear]);
                        let mut shifted =
                            stationary[step][k].doppler[ear].min(stationary[start][k].doppler[ear]);
                        self.coarse.record(db(nominal), describe);
                        if !switch && db(nominal).max(db(shifted)) >= 0.5 {
                            for j in start..=step {
                                let levels = fine[j][ear].get_or_insert_with(|| {
                                    self.refinements += 1;
                                    fine_neighbour(
                                        reference,
                                        &positions[j..=j + 1],
                                        n,
                                        direct,
                                        hz,
                                        ear,
                                    )
                                });
                                nominal = nominal.min(levels[0]);
                                shifted = shifted.min(levels[1]);
                            }
                        }
                        self.notch.record(db(nominal), describe);
                        self.doppler.record(db(shifted), describe);
                    };
                    measure(step, least);
                    if step > 0 && len > 1 {
                        // Include windows straddling samples from both blocks.
                        let boundary = warm + step * n;
                        let (cross, _) =
                            minimum_window(&y[boundary + 1 - len..boundary + len - 1], ear, len);
                        measure(step - 1, cross);
                    }
                }
            }
        }
    }

    fn report(&self, name: &str) -> bool {
        println!(
            "G4 {name} coarse_loss_dB={:.5} refinements={} {}",
            self.coarse.value, self.refinements, self.coarse.input
        );
        println!(
            "G4 {name} instantaneous_peak_loss_dB={:.5} {}",
            self.instantaneous.value, self.instantaneous.input
        );
        println!(
            "G4 {name} Doppler_neighbour_loss_dB={:.5} {}",
            self.doppler.value, self.doppler.input
        );
        self.notch.diagnostic(&format!("G4 {name} excess_loss_dB"));
        self.auditory.report(name)
            & self
                .edge
                .check(&format!("G4 {name} block_edge_residual"), 0.005)
            & self
                .interior
                .check(&format!("G4 {name} in_block_residual"), 0.005)
            & self.thd.check(&format!("G4 {name} static_THD_dB"), -90.)
    }
}

pub fn motion(cfg: &BinauralConfig, dense: bool) -> bool {
    let mut reference = Probe::new(cfg, N, true);
    let mut moving = [Motion::default(), Motion::default()];
    let mut changing = [Motion::default(), Motion::default()];
    let freq: Vec<f64> = if dense {
        std::iter::once(1000.)
            .chain((2000..=16000).step_by(500).map(f64::from))
            .chain([3150., 6300.])
            .collect()
    } else {
        vec![
            1000., 2000., 2500., 3150., 4000., 5000., 6300., 8000., 10000., 12500., 16000.,
        ]
    };
    for (i, direct) in [true, false].into_iter().enumerate() {
        let mut p = Probe::new(cfg, N, direct);
        for sweep in [Sweep::Horizontal, Sweep::Median, Sweep::HeadTurn] {
            moving[i].measure(&mut p, &mut reference, direct, sweep, &freq, dense);
        }
        for d in directions(dense) {
            changing[i].measure(
                &mut p,
                &mut reference,
                direct,
                Sweep::Handoff(d),
                &freq,
                dense,
            );
        }
        let mut odd = Probe::new(cfg, 127, direct);
        moving[i].measure(
            &mut odd,
            &mut reference,
            direct,
            Sweep::HeadTurn,
            &freq,
            dense,
        );
        changing[i].measure(
            &mut odd,
            &mut reference,
            direct,
            Sweep::Handoff(Direction::new(-30., -30.)),
            &freq,
            dense,
        );
    }
    moving[0].report("A")
        & moving[1].report("B")
        & changing[0].report("A->B")
        & changing[1].report("B->A")
}

// A small independent replay set for CI. These measured holes involve both
// directions of transfer, including an almost inaudible high-frequency ear.
// Keep fixed tones between the coarse screen bins and exercise the entire
// tail, not only the instant at which the dry signals would cancel.
#[cfg(test)]
pub fn replay_regressions(cfg: &BinauralConfig) {
    let mut p = Probe::new(cfg, N, true);
    // Include fixed wide-band controls in addition to all tone triggers.
    // A deep but very narrow dip must remain visible without failing a
    // band whose integrated power is intact.
    let mut worst = Worst::default();
    let mut bands = Worst::default();
    // A strong upper-octave adjustment caused 1.98 dB extra loss over a
    // whole 826 Hz band between two H7 elevation rings. Always replay it.
    let shadow = Direction::new(115.5, -81.25);
    let centre = 7_427.939_758;
    bands.record(motion_erb::replay_band(&mut p, shadow, centre), || {
        format!(
            "{shadow:?} centre_Hz={centre} width_Hz={:.4}",
            erb_width(centre)
        )
    });
    for (az, el, hz) in [
        (110.523_429_935_894_8, -73.551_310_236_253_6, 5870.),
        (114.256_033_103_652_4, -72.633_451_324_875_8, 5690.),
        (-114.081_607_727_2, -87.154_567_7, 15_498.425),
        (-59.645_194_078, -80.702_328_664, 3276.),
        (30., -81., 2000.),
        (-30., -81., 2000.),
        (-108., -54., 2000.),
        (-108., -54., 2001.),
        (30., -81., 2005.),
        (30., -81., 2010.),
        (30., -81., 2015.),
        (30., -81., 2018.),
        // Ear-side minima can move between measured elevation rings.
        // Both transfers are probed even when only one originally failed.
        (29., -81., 2011.),
        (29.5, -81., 2005.),
        (29.75, -81.25, 2003.),
        (30., -81.25, 2005.),
        (30.25, -81.25, 2005.),
        (30.5, -81., 2008.),
        (29.5, -81., 2020.),
        (29.5, -81., 2002.),
        (29.75, -81., 2006.),
        (30., -81.25, 2020.),
        (30.25, -81., 2007.),
        (30.5, -81., 2027.),
        (-29.75, -81., 2049.),
        (30.652_058_849, -81.309_557_805, 2042.75),
        (30.125, -80.875, 2020.),
        (29.438_163_52, -80.965_781_476, 2016.25),
        (29.811_601_061, -80.971_300_274, 2015.75),
        // Hold the crossover, simultaneous low-pressure bands, and
        // sub-bin endpoint zeros to the same 1 ms moving-window test.
        (-59.5, -80.75, 3235.),
        (-59.27, -80.68, 3230.),
        (-50.486_476_421_5, -80.930_867_604_5, 3405.),
        (-50.31, -80.87, 3400.),
        (-50.31, -80.87, 3410.),
        (45.211_277_066_6, -80.648_068_131_3, 3_504.730_16),
        (45.211_277_066_6, -80.648_068_131_3, 3505.),
        (112.364_14, -6.955_23, 3650.),
        (107.127_748_458_819_7, -71.921_113_537_795_6, 5159.25),
        (107.377_845_253_657_8, -71.947_429_995_920_6, 5191.25),
        (107.377_845_253_657_8, -71.947_429_995_920_6, 5220.5),
        (106.578_730_721_714_1, -73.203_412_653_989_3, 5409.75),
        (109.12, -73.91, 5551.),
        (110.07, -73.71, 5667.),
        (110.12, -73.96, 5975.),
        (110.5, -71.75, 6120.),
        (110.5, -71.75, 6125.),
        (103.3, -74., 6200.),
        (-58.388_113_446, -17.744_038_439_8, 6_469.025_52),
        (115.25, -64.8, 8043.5),
        (-109., -17.83, 10655.),
        (-31.15, -81.76, 10775.),
        (-116.543_434, 0.306_569, 10835.),
        (-31.15, -81.76, 10845.75),
        (102.623_91, 17.530_615, 14290.),
        (120.030_62, 17.823_91, 15270.),
        (-114.291_612_872_1, -87.187_841_515_5, 15490.),
        (-114.285_351_024_8, -87.239_021_303_8, 15500.),
        (-133.117_229_921_916_08, 21.301_846_108_404_053, 12270.),
        (-77.666_915_019_719_45, -5.154_618_209_732_233_5, 8905.),
        (-142.589_274_519_341_42, -9.669_738_838_673_142, 13230.),
        (-142.589_274_519_341_42, -9.669_738_838_673_142, 13235.),
        (172.550_478_381_341_24, -17.974_503_761_057_59, 7595.),
        (140.089_298_631_530_26, -20.344_027_730_694_314, 6415.),
        (30., -81., 2020.),
        (175., -81., 2150.),
        (160., -81., 2050.),
        (100., -81., 2282.3),
        (100., -81., 2285.),
        (90., -81., 2295.),
        (-150., -81., 2325.),
        (-148.3, -81., 2355.),
        (-148.3, -81., 2360.),
        (-150., -81., 2450.),
        (160., -81., 2400.),
        (144., -81., 2500.),
        (24.1, -81., 2579.76),
        (13.3, -81., 2585.),
        (13.3, -81., 2590.),
        (110., -75., 2770.),
        (165., -75., 3166.91),
        (85., -81., 3282.11),
        (85., -81., 3282.126),
        (-60., -81., 3290.),
        (-60., -81., 3295.),
        (-175., -75., 4650.),
        (-175., -75., 4700.),
        (-80., -81., 4700.),
        (-80., -81., 4750.),
        (108.4, -81., 5150.),
        (109., -81., 5170.),
        (25., -81., 5785.),
        (24.1, -81., 5815.),
        (24.1, -81., 5825.),
        (114.1, -64.8, 5870.),
        (-109., -64.8, 5895.),
        (-55., -81., 5925.),
        (-55., -81., 5930.),
        (-122.2, -60., 5940.),
        (-55., -81., 5950.),
        (-50., -81., 6005.),
        (-50., -81., 6045.),
        (-50., -81., 6050.),
        (40., -81., 6050.),
        (110., -75., 6105.),
        (50., -75., 6300.),
        (-15., -81., 6360.),
        (-55., -81., 7155.),
        (30., -15., 7184.25),
        (30., -15., 7185.),
        (166.7, -75., 7600.),
        (-12.7, -81., 7675.),
        (-166.7, -75., 7800.),
        (-166.7, -75., 8045.),
        (-12.7, -81., 8075.),
        (-60., -81., 9030.),
        (-40., -81., 9307.5),
        (72.9, -64.8, 9618.75),
        (-63.4, -75., 9500.),
        (-45., 17.5, 9500.),
        (-110., -81., 10195.5),
        (-77.2, -81., 10220.),
        (-77.2, -81., 10225.),
        (-60., -25., 10343.75),
        (72.9, -17.5, 10470.),
        (77.3, -81., 10485.),
        (-115., -54., 10513.),
        (-30., -81., 10530.),
        (-161., -81., 10660.),
        (-102.7, -64.8, 10675.),
        (-5., -75., 10725.),
        (-5., -75., 10725.5),
        (-63.4, -60., 10767.84),
        (-116.6, 0., 10835.),
        (-116.6, 0., 10840.),
        (64., 60., 11285.),
        (64., 60., 11285.5),
        (-75., -81., 11487.25),
        (-75., -81., 11490.),
        (-76.7, -75., 11525.),
        (-107.1, -81., 11700.),
        (159.1, -75., 12110.),
        (-75., -81., 12655.),
        (-77.2, 64.8, 13268.),
        (175., -45., 13538.75),
        (-50., 0., 13575.),
        (-50., 0., 13587.5),
        (-40., -75., 14060.),
        (-50., 25., 14112.5),
        (90., -81., 14115.),
        (120., -81., 15055.48),
        (-12.7, -81., 15100.),
        (-116.6, 30., 15285.),
        (-117.9, -75., 15290.),
        (120., 17.5, 15300.),
        (103.3, 30., 15310.),
        (120., 17.5, 15312.5),
        (76.7, -81., 16000.),
    ] {
        let d = Direction::new(az, el);
        let [a, b] = [true, false].map(|direct| response(&p.impulse(d, direct, None), hz));
        let path = Sweep::Handoff(d).positions(N);
        let mut replay = matches!(hz, 5870. | 5690. | 5220.5 | 3276. | 15_498.425 | 2020.);
        for direct in [true, false] {
            let samples = sweep_signal(&mut p, direct, &path, true, hz);
            for ear in 0..2 {
                let low = a[ear].norm_sqr().min(b[ear].norm_sqr());
                let (power, at) = minimum_window(&samples[3840..], ear, 48);
                assert!(low > 0. && power > 0. && power.is_finite());
                let loss = 10. * (low / power).log10();
                worst.record(loss, || {
                    format!("{d:?} hz={hz} ear={ear} from_a={direct} start={at}")
                });
                replay |= loss >= 1.;
            }
        }
        if replay {
            let loss = motion_erb::replay_band(&mut p, d, hz);
            bands.record(loss, || {
                format!("{d:?} centre_Hz={hz} width_Hz={:.4}", erb_width(hz))
            });
        }
    }
    let name = format!(
        "G4 {:?} {}OA regression",
        cfg.hybrid.decoder, cfg.hybrid.hoa_order
    );
    worst.diagnostic(&format!("{name} single_tone_loss_dB"));
    assert!(bands.check(&format!("{name} ERB_loss_dB"), 1.5));
}

// With a fixed route and pose, inserting silent samples must not change
// the response at a later, nonzero sample. 293-frame spacing skips knots
// without aligning the pulses to either block length.
#[cfg(test)]
pub fn sparse_linearity(cfg: &BinauralConfig) -> f64 {
    let mut worst = 0_f64;
    for n in [127_usize, 480] {
        let mut p = Probe::new(cfg, n, true);
        let len = (FADE + 960).next_multiple_of(n);
        let dense: Vec<_> = (0..len)
            .map(|j| 0.0625 * (j as f32 * 0.314159 + 0.438).cos())
            .collect();
        let mut pulses = vec![0_f32; len];
        for i in (150..FADE).step_by(293) {
            pulses[i] = if (i / 293) % 2 == 0 { 0.5 } else { -0.5 };
        }
        let both: Vec<_> = dense.iter().zip(&pulses).map(|(x, y)| x + y).collect();
        let prior = vec![0.; FADE.next_multiple_of(n)];
        for (az, el) in [
            (30., -81.),
            (-30., -81.),
            (175., -81.),
            (-108., -54.),
            (160., -81.),
            (50., -75.),
            (76.7, -81.),
            (144., -81.),
        ] {
            let d = Direction::new(az, el);
            for direct in [true, false] {
                let [a, b, ab] = [&dense, &pulses, &both].map(|x| {
                    p.restart(direct);
                    p.run(d, &prior);
                    p.verify(direct);
                    p.route(!direct);
                    let y = p.run(d, x);
                    p.verify(!direct);
                    y
                });
                let error = a
                    .iter()
                    .flatten()
                    .zip(b.iter().flatten())
                    .zip(ab.iter().flatten())
                    .map(|((x, y), z)| (x + y - z).abs())
                    .fold(0., f64::max);
                worst = worst.max(error);
            }
        }
    }
    worst
}

// Evaluate every identified knot at every tone. The minimum over a linear
// segment is the orthogonal projection onto that complex-valued segment,
// clamped to [0,1]. No search over arbitrarily spaced angular samples.
struct KnotFft {
    fft: Arc<dyn rustfft::Fft<f64>>,
    scratch: Vec<C>,
    signal: Vec<C>,
    bins: Vec<usize>,
}
impl KnotFft {
    fn new(bands: Bands) -> Self {
        let n = FS as usize / bands.step();
        let fft = FftPlanner::new().plan_fft_forward(n);
        let scratch = vec![C::default(); fft.get_inplace_scratch_len()];
        Self {
            fft,
            scratch,
            signal: vec![C::default(); n],
            bins: bands.frequencies().map(|hz| hz / bands.step()).collect(),
        }
    }
    fn scan(&mut self, filters: &Glide) -> [Vec<Phasor>; 2] {
        filters.each_ref().map(|bank| {
            let mut h = Vec::with_capacity(self.bins.len() * bank.c.len());
            let n = self.signal.len();
            for impulse in &bank.c {
                self.signal.fill(C::default());
                for part in impulse.chunks(n) {
                    for (z, &[a, b]) in self.signal.iter_mut().zip(part) {
                        *z += C::new(a, b);
                    }
                }
                self.fft
                    .process_with_scratch(&mut self.signal, &mut self.scratch);
                for &k in &self.bins {
                    let x = self.signal[k];
                    let y = self.signal[n - k].conj();
                    h.push([(x + y) * 0.5, (x - y) * C::new(0., -0.5)]);
                }
            }
            h
        })
    }
    fn loss(&self, all: &[Vec<Phasor>; 2], freq: usize, a: Phasor, b: Phasor) -> [Stereo; 2] {
        let stride = self.bins.len();
        let denominator = [0, 1].map(|e| a[e].norm_sqr().min(b[e].norm_sqr()));
        all.each_ref().map(|bank| {
            let mut power = denominator;
            let mut first = a;
            let count = bank.len() / stride - 1;
            for k in 1..=count {
                let v = k as f64 / count as f64;
                let c = bank[k * stride + freq];
                for ear in 0..2 {
                    let next = a[ear] * (1. - v) + b[ear] * v + c[ear];
                    let diff = next - first[ear];
                    let t =
                        (-(first[ear] * diff.conj()).re / diff.norm_sqr().max(1e-30)).clamp(0., 1.);
                    power[ear] = power[ear].min((first[ear] + t * diff).norm_sqr());
                    first[ear] = next;
                }
            }
            [0, 1].map(|ear| 10. * (denominator[ear].max(1e-30) / power[ear].max(1e-30)).log10())
        })
    }
}

// A static mixture can miss a late cancellation when earlier input is
// still ringing. Screen the actual *input-side* weights by convolving each
// measured FIR with a modulated tone. A grid has a common period of
// 48,000 / step samples. Fold or pad the taps to evaluate all tones at once.
struct FadeScreen {
    auditory: Option<handoff_erb::Screen>,
    fft: Arc<dyn rustfft::Fft<f64>>,
    scratch: Vec<C>,
    weights: Vec<f64>,
    bins: Vec<usize>,
}

struct FadeBounds {
    least: [Stereo; 2],
    greatest: [Stereo; 2],
}

impl FadeScreen {
    fn new(bands: Bands) -> Self {
        let fft = FftPlanner::new().plan_fft_forward(FS as usize / bands.step());
        let scratch = vec![C::default(); fft.get_inplace_scratch_len()];
        let weights = (0..=FADE + 1920)
            .map(|i| {
                let t = ((i as f64 + 1. - 960.) / FADE as f64).clamp(0., 1.);
                let (s, c) = (FRAC_PI_2 * quintic(t)).sin_cos();
                (c - s) / (c + s)
            })
            .collect();
        Self {
            auditory: matches!(bands, Bands::Grid | Bands::DenseGrid | Bands::FiveHz)
                .then(|| handoff_erb::Screen::new(bands.step())),
            fft,
            scratch,
            weights,
            bins: bands.frequencies().map(|hz| hz / bands.step()).collect(),
        }
    }

    fn predict(
        &mut self,
        a: &[Stereo],
        b: &[Stereo],
        glide: &Glide,
        plan: &GlidePlan,
    ) -> Vec<FadeBounds> {
        assert_eq!((a.len(), b.len()), (960, 960));
        // Pack the real L and R impulse responses as a single complex FFT.
        let pack = |x: Stereo| C::new(x[0], x[1]);
        let taps: Vec<_> = (0..960)
            .map(|i| {
                let (a, b) = (pack(a[i]), pack(b[i]));
                [(a + b) * 0.5, (a - b) * 0.5]
            })
            .collect();
        // Each window includes all 48 output frames, even at a block boundary.
        let window = 48;
        let mut ring = vec![vec![[[0.; 2]; 2]; self.bins.len()]; window];
        let mut sum = vec![[[0.; 2]; 2]; self.bins.len()];
        let mut bounds: Vec<_> = self
            .bins
            .iter()
            .map(|_| FadeBounds {
                least: [[f64::INFINITY; 2]; 2],
                greatest: [[0.; 2]; 2],
            })
            .collect();
        let size = self.fft.len();
        let mut folded = [vec![C::default(); size], vec![C::default(); size]];
        if let Some(screen) = &mut self.auditory {
            for (side, ir) in [a, b].into_iter().enumerate() {
                let x = &mut folded[side];
                assert!(size >= ir.len());
                for (dst, &v) in x.iter_mut().zip(ir) {
                    *dst = pack(v);
                }
                self.fft.process_with_scratch(x, &mut self.scratch);
                screen.endpoint(side, x);
            }
        }
        for t in 0..FADE + 960 {
            for signal in &mut folded {
                signal.fill(C::default());
            }
            for (period, chunk) in taps.chunks(size).enumerate() {
                for (i, &[centre, delta]) in chunk.iter().enumerate() {
                    let n = period * size + i;
                    let change = self.weights[960 + t - n] * delta;
                    folded[0][i] += centre + change;
                    folded[1][i] += centre - change;
                    if n < TRAINING_SUPPORT && n <= t && t - n < FADE {
                        for (path, bank) in glide.iter().enumerate() {
                            let point = plan.route[path].timeline[t - n];
                            folded[path][i] += pack(bank.tap(point, n));
                        }
                    }
                }
            }
            for (path, spectrum) in folded.iter_mut().enumerate() {
                self.fft.process_with_scratch(spectrum, &mut self.scratch);
                if let Some(screen) = &mut self.auditory {
                    screen.observe(path, t, spectrum);
                }
                for (index, &k) in self.bins.iter().enumerate() {
                    let l = spectrum[k];
                    let r = spectrum[size - k].conj();
                    for (ear, x) in [l + r, l - r].into_iter().enumerate() {
                        let power = x.norm_sqr() * 0.25 / window as f64;
                        let previous = &mut ring[t % window][index][path][ear];
                        let current = &mut sum[index][path][ear];
                        *current += power - *previous;
                        *previous = power;
                        if t + 1 >= window {
                            let bound = &mut bounds[index];
                            bound.least[path][ear] = bound.least[path][ear].min(*current);
                            bound.greatest[path][ear] = bound.greatest[path][ear].max(*current);
                        }
                    }
                }
            }
        }
        bounds
    }
}

#[cfg(test)]
pub fn check_fade_screen() {
    // Direct scalar sum, independent of the packed FFT and tridiagonal fit.
    // The knots differ by path and ear. Include taps on both sides of two
    // 96-frame folds and a tail well past the last modulated input sample.
    let taps = [
        (0, [0.37, -0.21], [0.08, 0.62], [-0.11, 0.24]),
        (95, [-0.13, 0.32], [0.25, -0.19], [0.31, 0.03]),
        (96, [0.44, 0.19], [-0.36, 0.16], [0.05, -0.37]),
        (193, [-0.25, 0.21], [0.14, 0.03], [0.11, -0.02]),
        (383, [0.11, -0.37], [0.17, 0.06], [-0.28, 0.02]),
    ];
    let mut a = vec![[0.; 2]; 960];
    let mut b = a.clone();
    for (n, x, y, _) in taps {
        a[n] = x;
        b[n] = y;
    }
    for intervals in [1, 16, 48, 64] {
        let plan = GlidePlan::new(intervals);
        // Deliberately evaluate the nodal coordinates with a separate
        // quintic polynomial and unrounded f64 pressure calculation.
        let coordinate = |at: usize, path: usize| {
            let u = (at + 1).min(FADE) as f64 / FADE as f64;
            let phase = FRAC_PI_2 * (10. * u.powi(3) - 15. * u.powi(4) + 6. * u.powi(5));
            let (s, c) = phase.sin_cos();
            let b = if path == 0 { s / (s + c) } else { c / (s + c) };
            f64::from((b as f32) * intervals as f32)
        };
        let sample = |x: f64, path: usize| {
            let shape = |j: usize| {
                if j == 0 || j >= intervals {
                    0.
                } else {
                    (j as f64 * if path == 0 { 0.37 } else { -0.93 }).sin()
                }
            };
            let k = x as usize;
            let t = x - k as f64;
            (1. - t) * shape(k) + t * shape(k + 1)
        };
        let banks: Glide = std::array::from_fn(|path| {
            let spec = &plan.route[path];
            let mut c = vec![vec![[0.; 2]; TRAINING_SUPPORT]; intervals + 1];
            for (k, row) in c.iter_mut().enumerate().take(intervals).skip(1) {
                let x = coordinate(spec.training[k], path);
                for (n, _, _, z) in taps {
                    row[n] = z.map(|v| v * sample(x, path));
                }
            }
            spec.solve(&mut c);
            for (k, row) in c.iter().enumerate() {
                for (n, _, _, z) in taps {
                    for (ear, v) in z.into_iter().enumerate() {
                        assert!((row[n][ear] - v * sample(k as f64, path)).abs() < 1e-10);
                    }
                }
            }
            KnotBank { c, outside: 0. }
        });
        for (bands, bins) in [
            (Bands::Regular, 29),
            (Bands::Between, 252),
            (Bands::Grid, 281),
            (Bands::DenseGrid, 561),
            (Bands::FiveHz, 2801),
        ] {
            let measured = FadeScreen::new(bands).predict(&a, &b, &banks, &plan);
            assert_eq!(measured.len(), bins);
            let mut spectra = KnotFft::new(bands);
            let values = spectra.scan(&banks);
            for (index, (hz, both)) in bands.frequencies().zip(measured).enumerate() {
                if ![
                    2000, 2015, 2050, 2325, 3150, 3975, 5500, 5825, 7185, 10650, 11500, 11525,
                    12655, 15950, 15975, 15995, 16000,
                ]
                .contains(&hz)
                {
                    continue;
                }
                let w = TAU * hz as f64 / FS;
                let [ha, hb] = [&a, &b].map(|h| response(h, hz as f64));
                let losses = spectra.loss(&values, index, ha, hb);
                for (path, power) in both.least.into_iter().enumerate() {
                    for (ear, actual) in power.into_iter().enumerate() {
                        let mut expected = Vec::with_capacity(FADE + 960);
                        for t in 0..FADE + 960 {
                            let value = taps
                                .iter()
                                .map(|&(n, a, b, c)| {
                                    let u =
                                        (t + 1).saturating_sub(n).min(FADE) as f64 / FADE as f64;
                                    let theta = FRAC_PI_2
                                        * (10. * u.powi(3) - 15. * u.powi(4) + 6. * u.powi(5));
                                    let (s, v) = theta.sin_cos();
                                    let main = if path == 0 {
                                        v * a[ear] + s * b[ear]
                                    } else {
                                        s * a[ear] + v * b[ear]
                                    };
                                    let extra = if n > t || t - n >= FADE {
                                        0.
                                    } else {
                                        sample(coordinate(t - n, path), path) * c[ear]
                                    };
                                    C::from_polar(main / (s + v) + extra, w * (t as f64 - n as f64))
                                })
                                .sum::<C>();
                            expected.push(value.norm_sqr());
                        }
                        let least = expected
                            .windows(48)
                            .map(|x| x.iter().sum::<f64>() / 48.)
                            .fold(f64::INFINITY, f64::min);
                        let peak = expected
                            .windows(48)
                            .map(|x| x.iter().sum::<f64>() / 48.)
                            .fold(0., f64::max);
                        assert!((both.greatest[path][ear] - peak).abs() < 1e-10);
                        assert!(
                            (actual - least).abs() < 1e-10,
                            "intervals={intervals} hz={hz} path={path} ear={ear} predicted={actual} direct={least}"
                        );
                        let lower = ha[ear].norm().min(hb[ear].norm());
                        for j in 0..=intervals {
                            let u = j as f64 / intervals as f64;
                            let expected = ha[ear] * (1. - u)
                                + hb[ear] * u
                                + response(&banks[path].c[j], hz as f64)[ear];
                            let drop = 20. * (lower / expected.norm()).log10();
                            assert!(drop <= losses[path][ear] + 1e-8);
                        }
                    }
                }
            }
        }
    }
}

// This targeted replay complements the fixed angular motion grid. The static
// screen is a prioritization heuristic, not a bound on a time-varying filter.
#[cfg(not(test))]
fn handoff_risk(
    cfg: &BinauralConfig,
    raw: bool,
    bands: Bands,
    count: usize,
    interpolated: bool,
) -> bool {
    #[derive(Clone, Copy)]
    struct Rise {
        db: f64,
        position: Direction,
        hz: f64,
        ear: usize,
        endpoints: Stereo,
    }
    #[derive(Default)]
    struct Totals {
        scanned: usize,
        predicted: usize,
        dynamic_only: usize,
        replayed: usize,
        failed: [usize; 2],
        peaks: [Worst; 2],
    }
    let mut totals: [Totals; 2] = Default::default();
    let mut p = Probe::new(cfg, N, true);
    let grid = matches!(bands, Bands::Grid | Bands::DenseGrid | Bands::FiveHz);
    let tag = match (cfg.hybrid.reference, bands) {
        (false, _) if interpolated => "H7interpolated",
        (false, Bands::Regular) => "H7",
        (false, Bands::Between) => "H7fine",
        (false, Bands::Grid | Bands::DenseGrid | Bands::FiveHz) => "H7grid",
        (true, Bands::Regular) => "Analytic",
        (true, Bands::Between) => "AnalyticFine",
        (true, Bands::Grid | Bands::DenseGrid | Bands::FiveHz) => unreachable!(),
    };
    let mut model = FadeScreen::new(bands);
    let plan = GlidePlan::new(count);
    let mut fft = KnotFft::new(bands);
    let angles = if interpolated {
        interpolated_directions()
    } else if grid {
        let mut rows = measured_directions();
        rows.extend(directions(true));
        rows
    } else if !cfg.hybrid.reference && bands == Bands::Regular {
        measured_directions()
    } else {
        directions(true)
    };
    let positions = angles.len();
    let frequencies = bands.frequencies().count();
    let mut peaks = [Worst::default(), Worst::default()];
    let mut static_fails = [0usize; 2];
    let mut observed_high = [[false; 2]; 2];
    let mut precision = Worst::default();
    let mut auditory = handoff_erb::Report::default();
    let mut positions_replayed = 0;
    let mut pairs = 0;
    let mut static_hits = 0;
    let mut dynamic_hits = 0;
    let mut replayed = 0;
    let mut failed = [0; 2];
    let mut rises: [Option<Rise>; 2] = [None, None];
    println!(
        "G4 {tag} step_Hz={} exclude_500_multiples={} above_4000_Hz_step={}",
        bands.step(),
        bands == Bands::Between,
        bands.step()
    );
    if raw {
        let extra = if grid {
            ",AB_pred_rise_dB,BA_pred_rise_dB"
        } else {
            ""
        };
        println!(
            "{tag},az_deg,el_deg,hz,ear,A_dB,B_dB,phase_AB_deg,static_A_to_B_dB,static_B_to_A_dB,static_AB_loss_dB,static_ABC_loss_dB,AB_loss_dB,AB_start,BA_loss_dB,BA_start,AB_pred_dB,BA_pred_dB{extra}"
        );
    }
    println!("G4 {tag} intervals={count} weights=quintic frames={FADE}");
    for d in angles {
        let [left, right] = [true, false].map(|direct| p.impulse(d, direct, None));
        let banks = plan.identify(&mut p, d, &left, &right);
        let spectra = fft.scan(&banks);
        let predictions = model.predict(&left, &right, &banks, &plan);
        if let Some(screen) = &model.auditory {
            auditory.add(screen, d);
        }
        let mut triggered_here = false;
        for (i, hz) in bands.frequencies().enumerate() {
            let hz = hz as f64;
            let [a, b] = [&left, &right].map(|h| response(h, hz));
            let by_path = fft.loss(&spectra, i, a, b);
            let losses = [0, 1].map(|ear| {
                [
                    cancellation(a[ear], b[ear]),
                    by_path[0][ear].max(by_path[1][ear]),
                ]
            });
            for path in 0..2 {
                for ear in 0..2 {
                    let drop = by_path[path][ear];
                    static_fails[path] += usize::from(drop >= 1.5);
                    peaks[path].record(drop, || format!("{d:?} hz={hz} ear={ear}"));
                    observed_high[path][ear] |=
                        spectra[path][count / 2 * frequencies + i][ear].norm() > 1e-4;
                }
            }
            let db = |power: f64| 10. * power.max(1e-30).log10();
            let predicted = predictions[i].least.map(|power| {
                [0, 1].map(|ear| db(a[ear].norm_sqr().min(b[ear].norm_sqr())) - db(power[ear]))
            });
            pairs += 1;
            let stationary = losses.iter().any(|v| v[1] >= 1.);
            let dynamic = predicted.iter().flatten().any(|&x| x >= 1.);
            static_hits += usize::from(stationary);
            dynamic_hits += usize::from(dynamic);
            // Replay both ears on a 1 dB single-tone trigger. The band
            // test covers every direction, regardless of this diagnostic.
            let replay = (stationary || dynamic).then(|| {
                positions_replayed += usize::from(!triggered_here);
                triggered_here = true;
                replayed += 1;
                let positions = Sweep::Handoff(d).positions(N);
                [true, false].map(|direct| {
                    let y = sweep_signal(&mut p, direct, &positions, true, hz);
                    [0, 1].map(|ear| minimum_window(&y[3840..], ear, 48))
                })
            });
            for ear in 0..2 {
                let a_db = db(a[ear].norm_sqr());
                let b_db = db(b[ear].norm_sqr());
                let endpoint = a_db.min(b_db);
                let rise = predictions[i]
                    .greatest
                    .map(|power| db(power[ear]) - a_db.max(b_db));
                for (path, db) in rise.into_iter().enumerate() {
                    assert!(db.is_finite());
                    if rises[path].is_none_or(|previous| db > previous.db) {
                        rises[path] = Some(Rise {
                            db,
                            position: d,
                            hz,
                            ear,
                            endpoints: [a_db, b_db],
                        });
                    }
                }
                // -40 dB is only a reporting split, with unity input amplitude
                // as the reference. Retain the same tone counts for both groups.
                let t = &mut totals[usize::from(endpoint < -40.)];
                t.scanned += 1;
                t.predicted += usize::from(losses[ear][1] >= 1.5);
                t.dynamic_only += usize::from(dynamic && !stationary);
                let mut trace = String::new();
                if let Some(evidence) = replay {
                    t.replayed += 1;
                    for (i, levels) in evidence.into_iter().enumerate() {
                        let (level, at) = levels[ear];
                        let loss = endpoint - db(level);
                        precision.record((predicted[i][ear] - loss).abs(), || {
                            format!(
                                "{d:?} hz={hz} ear={ear} path={i} start={at} predicted={:.6} observed={loss:.6}",
                                predicted[i][ear]
                            )
                        });
                        t.peaks[i].record(loss, || {
                            format!(
                                "{d:?} hz={hz} ear={ear} start={at} A_dB={a_db:.4} B_dB={b_db:.4} fade_dB={:.4}",
                                db(level)
                            )
                        });
                        t.failed[i] += usize::from(loss >= 1.5);
                        failed[i] += usize::from(loss >= 1.5);
                        if !raw && loss >= 1.5 && (interpolated || failed[i] <= 32) {
                            let path = ["A->B", "B->A"][i];
                            eprintln!(
                                "G4 {tag} {path} {d:?} hz={hz} ear={ear} start={at} A_dB={a_db:.4} B_dB={b_db:.4} loss_dB={loss:.6}"
                            );
                        }
                        if raw {
                            trace += &format!(",{loss:.8},{at}");
                        }
                    }
                } else if raw {
                    trace += ",,,,";
                }
                if raw {
                    let phase = (a[ear] * b[ear].conj()).arg().to_degrees();
                    let extra = if grid {
                        format!(",{:.8},{:.8}", rise[0], rise[1])
                    } else {
                        String::new()
                    };
                    println!(
                        "{tag},{:.9},{:.9},{hz},{ear},{a_db:.8},{b_db:.8},{phase:.7},{:.10},{:.10},{:.8},{:.8}{trace},{:.8},{:.8}{extra}",
                        d.az,
                        d.el,
                        by_path[0][ear],
                        by_path[1][ear],
                        losses[ear][0],
                        losses[ear][1],
                        predicted[0][ear],
                        predicted[1][ear]
                    );
                }
            }
        }
    }
    if !cfg.hybrid.reference {
        assert!(
            observed_high.into_iter().flatten().all(|v| v),
            "absent correction in a route or ear"
        );
    }
    for (i, name) in ["A->B", "B->A"].into_iter().enumerate() {
        // The loss threshold is relative to the weaker stationary endpoint.
        // Independently replay the largest predicted gain over the stronger
        // one, even if the loss screen did not flag that direction.
        let Rise {
            db,
            position,
            hz,
            ear,
            endpoints: [a, b],
        } = rises[i].unwrap();
        let positions = Sweep::Handoff(position).positions(N);
        let samples = sweep_signal(&mut p, i == 0, &positions, true, hz);
        let (at, power) = samples[3840..]
            .windows(48)
            .map(|w| w.iter().map(|x| x[ear].norm_sqr()).sum::<f64>() / 48.)
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        assert!(power.is_finite() && power > 0.);
        let peak = 10. * power.log10();
        println!(
            "G4 {tag} {name} predicted_max_rise_dB={db:.7} observed_rise_dB={:.7} {position:?} hz={hz} ear={ear} start={at} A_dB={a:.4} B_dB={b:.4} fade_dB={peak:.4}",
            peak - a.max(b)
        );
        println!(
            "G4 {tag} {name} static_segment_loss_dB max={:.7} ge_1.5dB={}/{} {}",
            peaks[i].value, static_fails[i], peaks[i].n, peaks[i].input
        );
    }
    println!(
        "G4 {tag} maximum prediction discrepancy dB={:.7} n={} {}",
        precision.value, precision.n, precision.input
    );
    let ears = 2 * replayed;
    assert_eq!(precision.n, 2 * ears);
    assert_eq!(positions * frequencies, pairs);
    assert_eq!(totals.iter().map(|t| t.scanned).sum::<usize>(), 2 * pairs);
    assert_eq!(totals.iter().map(|t| t.replayed).sum::<usize>(), ears);
    println!(
        "G4 {tag} positions_replayed={positions_replayed}/{positions} frequencies_per_position={frequencies} static_trigger_pairs={static_hits}/{pairs} dynamic_trigger_pairs={dynamic_hits}/{pairs} replayed_pairs={replayed}/{pairs} ears_per_route={ears}/{} AB_ge_1.5dB={}/{ears} BA_ge_1.5dB={}/{ears}",
        2 * pairs,
        failed[0],
        failed[1]
    );
    for (name, t) in ["endpoint_ge_-40dB", "endpoint_lt_-40dB"]
        .into_iter()
        .zip(totals)
    {
        println!(
            "G4 {tag} {name} static_ge_1.5dB={}/{} replayed_ears={}/{} dynamic_only={} trigger_dB=1",
            t.predicted, t.scanned, t.replayed, t.scanned, t.dynamic_only
        );
        for (i, path) in ["A->B", "B->A"].into_iter().enumerate() {
            if t.replayed > 0 {
                assert_eq!(t.peaks[i].n, t.replayed);
                let tag = format!(
                    "G4 {tag} {name} risk {path} ge_1.5dB={}/{} excess_loss_dB",
                    t.failed[i], t.replayed
                );
                t.peaks[i].diagnostic(&tag);
            }
        }
    }
    !grid || auditory.report(tag, positions, bands.step())
}

// This bounded, single-profile diagnostic checks bins between the G3 tones.
// It does not replace real tone and noise sweeps or the moving G4 test.
#[cfg(not(test))]
fn lf_grid(cfg: &BinauralConfig, dense: bool) -> bool {
    let path = cfg
        .hybrid
        .sofa_path
        .as_deref()
        .unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/data/sadie-h7.sofa"));
    // Match production's bounded local-path checks. Do not read a second
    // format or substitute the built-in head when the supplied file fails.
    let profile = match Profile::load(path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("lf-grid could not load the requested SOFA ({e:?})");
            return false;
        }
    };
    let measured = profile.measured_areas().len();
    let count = measured.min(4096);
    let anchors = (0..count)
        .map(|i| Direction::from_sofa(profile.directions()[i * measured / count]))
        .collect::<Vec<_>>();
    let sphere = (0..512)
        .map(|i| {
            let az = (i as f64 * 137.507_764_05) % 360. - 180.;
            let el = (1. - (2 * i + 1) as f64 / 512.).asin().to_degrees();
            Direction::new(az, el)
        })
        .collect();
    let mut nadir = vec![Direction::new(0., -90.)];
    let step = if dense { 1 } else { 5 };
    let elevations = (1..=20)
        .filter(|i| i % step == 0)
        .map(|i| -90. + f64::from(i) * 0.05)
        .chain([
            -88.5, -88., -87., -86., -85., -83., -82., -81., -79., -77., -75.,
        ]);
    for el in elevations {
        nadir.extend(
            (-175..=180)
                .step_by(5)
                .map(|az| Direction::new(f64::from(az), el)),
        );
    }
    println!(
        "lf-grid profile={path:?} radius_mm={:.3} measured_rows={measured} selected={count} row_index=floor(i*measured/selected) sphere=512_fibonacci",
        cfg.hybrid.head_radius_m * 1000.
    );
    println!(
        "lf-grid Hz=30:5:1500+31.5 nadir=pole+az(-175:5:180) el(-90+step:step:-89,-88.5,-88,-87,-86,-85,-83,-82,-81,-79,-77,-75) step={:.2}",
        f64::from(step) * 0.05
    );
    // 9600 samples give exactly 5 Hz between bins. Use direct evaluation
    // at 31.5 Hz. Both ears share one FFT of a packed stereo impulse.
    const SIZE: usize = 9600;
    let fft = FftPlanner::new().plan_fft_forward(SIZE);
    let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
    let mut x = vec![C::default(); SIZE];
    let hz: Vec<_> = [30., 31.5]
        .into_iter()
        .chain((35..=1500).step_by(5).map(f64::from))
        .collect();
    let mut transform = |ir: &[Stereo]| {
        x.fill(C::default());
        for (dst, &[l, r]) in x.iter_mut().zip(ir) {
            *dst = C::new(l, r);
        }
        fft.process_with_scratch(&mut x, &mut scratch);
        hz.iter()
            .map(|&f| {
                if f == 31.5 {
                    return response(ir, f);
                }
                let k = f as usize / 5;
                let mirrored = x[SIZE - k].conj();
                [
                    (x[k] + mirrored) * 0.5,
                    (x[k] - mirrored) * C::new(0., -0.5),
                ]
            })
            .collect::<Vec<_>>()
    };
    let mut p = Probe::new(cfg, N, true);
    p.run(Direction::default(), &[0.; 6 * N]);
    let mut pass = true;
    let mut groups = vec![("measured", anchors), ("sphere", sphere), ("nadir", nadir)];
    if dense {
        // The H7 lower ring crosses narrow right-ear notches between the
        // measured directions. Keep these 1440 positions separately counted.
        println!("lf-grid ring el=-75 az=-179.75:0.25:180");
        let ring = (-719..=720)
            .map(|i| Direction::new(f64::from(i) * 0.25, -75.))
            .collect();
        groups.push(("ring", ring));
    }
    for (name, group) in groups {
        let mut itd = [Worst::default(), Worst::default()];
        let mut origin = [Worst::default(), Worst::default()];
        let mut dc = Worst::default();
        let mut common = Worst::default();
        let mut failures = 0usize;
        for d in group {
            let target = Target::from_profile(cfg, d, &profile);
            let [a, b] = [true, false].map(|route| p.impulse(d, route, None));
            let base = mean(delay(&target.filters)) + CENTRE;
            let offsets = [mean(delay(&a)), mean(delay(&b))];
            for (o, time) in origin.iter_mut().zip(offsets) {
                o.record((time - base).abs(), || format!("{d:?}"));
            }
            dc.record((offsets[0] - offsets[1]).abs(), || format!("{d:?}"));
            let mut ear_phases = [0.; 2];
            let mut errors = [0.; 2];
            let va = transform(&a);
            let vb = transform(&b);
            let reference = transform(&target.filters);
            for (i, &f) in hz.iter().enumerate() {
                let w = TAU * f / FS;
                let [l, r] = reference[i];
                let target_phase = (l * r.conj()).arg() + w * target.propagation;
                for (j, [l, r]) in [va[i], vb[i]].into_iter().enumerate() {
                    assert!(
                        l.norm().min(r.norm()) > 1e-12,
                        "missing ear at {d:?} {f} Hz"
                    );
                    errors[j] = unwrap(errors[j], (l * r.conj()).arg() - target_phase);
                    itd[j].record(errors[j].abs() * 1e6 / (TAU * f), || {
                        format!("{d:?} hz={f}")
                    });
                }
                for (e, v) in ear_phases.iter_mut().enumerate() {
                    *v = unwrap(*v, (va[i][e] * vb[i][e].conj()).arg());
                }
                let delta = mean(ear_phases) / w;
                failures += usize::from(delta.abs() >= 0.05);
                common.record(delta.abs(), || {
                    format!("{d:?} hz={f} signed_samples={delta:.7}")
                });
            }
        }
        println!("lf-grid {name} phase_ge_0.05={failures}/{}", common.n);
        for (i, path) in ["A", "B"].into_iter().enumerate() {
            pass &= origin[i].check(&format!("lf-grid {name} {path}_origin_samples"), 0.05);
            pass &= itd[i].check(&format!("lf-grid {name} {path}_ITD_error_us"), 20.);
        }
        pass &= dc.check(&format!("lf-grid {name} DC_difference_samples"), 0.05);
        pass &= common.check(&format!("lf-grid {name} LF_phase_difference_samples"), 0.05);
    }
    pass
}

#[cfg(not(test))]
fn main() {
    let mut dense = false;
    let mut nodes = None;
    let mut raw = false;
    let mut analytic = false;
    let mut decoder = DecoderMode::BiMagLs;
    let mut sofa = None;
    let mut radius = None;
    let mut order = 3;
    let mut suite = "all".to_owned();
    let mut point = None;
    let mut five_hz = false;
    let mut interpolated = false;
    let mut args = std::env::args().skip(1);
    while let Some(option) = args.next() {
        match option.as_str() {
            "--dense" => dense = true,
            "--five-hz" => five_hz = true,
            "--interpolated" => interpolated = true,
            "--nodes" => {
                nodes = Some(
                    args.next()
                        .expect("missing --nodes value")
                        .parse::<usize>()
                        .expect("invalid node count"),
                )
            }
            "--raw" => raw = true,
            "--analytic" => analytic = true,
            "--magls-pc" => decoder = DecoderMode::MagLsPc,
            "--sofa" => sofa = Some(args.next().expect("--sofa requires an absolute path")),
            "--radius-mm" => {
                radius = Some(
                    args.next()
                        .expect("missing --radius-mm value")
                        .parse::<f32>()
                        .expect("invalid radius"),
                )
            }
            "--order" => order = args.next().unwrap().parse().unwrap(),
            "--suite" => suite = args.next().unwrap(),
            "--point" => {
                assert!(point.is_none(), "supply a single --point");
                let mut number = || {
                    args.next()
                        .expect("expected azimuth elevation Hz")
                        .parse::<f64>()
                        .expect("invalid --point coordinate")
                };
                point = Some((Direction::new(number(), number()), number()));
            }
            _ => panic!("unknown argument {option}"),
        }
    }
    assert!(matches!(
        suite.as_str(),
        "all"
            | "g3"
            | "g3-all"
            | "alignment"
            | "transport"
            | "splits"
            | "motion"
            | "handoff-risk"
            | "handoff-probe"
            | "handoff-grid"
            | "endpoints"
            | "lf-grid"
    ));
    assert_eq!(
        point.is_some(),
        suite == "handoff-probe",
        "use --suite handoff-probe with --point AZ_DEG EL_DEG HZ"
    );
    assert!(
        !raw || matches!(
            suite.as_str(),
            "handoff-risk" | "handoff-grid" | "endpoints"
        ),
        "--raw requires --suite handoff-risk, handoff-grid or endpoints"
    );
    assert!(
        !interpolated || suite == "handoff-grid",
        "--interpolated requires --suite handoff-grid"
    );
    assert!(
        !five_hz || suite == "handoff-grid",
        "--five-hz requires --suite handoff-grid"
    );
    let mut cfg = dry(analytic);
    if matches!(suite.as_str(), "lf-grid" | "endpoints") {
        if analytic || radius.is_some_and(|mm| !(70.0..=110.).contains(&mm)) {
            eprintln!("{suite} requires a measured profile and a 70–110 mm head radius");
            std::process::exit(2);
        }
        cfg.hybrid.sofa_path = sofa;
        if let Some(mm) = radius {
            cfg.hybrid.head_radius_m = mm / 1000.;
        }
    } else if sofa.is_some() || radius.is_some() {
        eprintln!("--sofa and --radius-mm require --suite lf-grid or endpoints");
        std::process::exit(2);
    }
    cfg.hybrid.decoder = decoder;
    cfg.hybrid.hoa_order = order;
    println!(
        "P1 48000 Hz dry K=1/0 decoder={decoder:?} order={order} analytic={analytic} dense={dense} suite={suite}"
    );
    if nodes.is_some()
        && (analytic
            || !matches!(
                suite.as_str(),
                "all" | "alignment" | "handoff-risk" | "handoff-grid"
            )
            || !matches!(nodes, Some(16 | 48 | 64)))
    {
        eprintln!("--nodes 16, 48 or 64 applies only to measured alignment and handoff checks");
        std::process::exit(2);
    }
    let mut pass = true;
    if suite == "endpoints" {
        assert!(!dense, "endpoints already covers the entire measured grid");
        endpoints::run(&cfg, raw);
    }
    if let Some((d, hz)) = point {
        assert!(!dense && !analytic, "handoff-probe uses H7 at one position");
        assert!(d.az.abs() <= 180. && d.el.abs() <= 90. && (2000.0..=16000.).contains(&hz));
        motion_erb::probe(&cfg, d, hz);
    }
    if suite == "all" || suite == "g3" {
        pass &= g3(&cfg, dense);
    }
    if suite == "g3-all" {
        assert!(!analytic, "g3-all is the H7 measured grid");
        pass &= g3_grid(&cfg, measured_directions());
    }
    if suite == "all" || suite == "alignment" {
        pass &= match nodes {
            Some(n) => alignment_for(&cfg, dense, n),
            None => alignment(&cfg, dense),
        };
    }
    if suite == "all" || suite == "transport" {
        pass &= transport(&cfg, dense);
    }
    if suite == "all" || suite == "splits" {
        pass &= splits(&cfg);
    }
    if suite == "all" || suite == "motion" {
        pass &= motion(&cfg, dense);
    }
    if suite == "handoff-risk" {
        let count = nodes.unwrap_or_else(|| GlidePlan::intervals(&cfg));
        pass &= transport(&cfg, true);
        pass &= handoff_risk(&cfg, raw, Bands::Regular, count, false);
        if dense {
            pass &= handoff_risk(&cfg, raw, Bands::Between, count, false);
        }
    }
    if suite == "handoff-grid" {
        assert!(!analytic, "handoff-grid requires the measured H7 profile");
        let count = nodes.unwrap_or_else(|| GlidePlan::intervals(&cfg));
        let bands = if five_hz {
            Bands::FiveHz
        } else if dense {
            Bands::DenseGrid
        } else {
            Bands::Grid
        };
        pass &= handoff_risk(&cfg, raw, bands, count, interpolated);
    }
    if suite == "lf-grid" {
        pass &= lf_grid(&cfg, dense);
    }
    if !pass {
        std::process::exit(1);
    }
}
