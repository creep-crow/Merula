//! Power in one equivalent rectangular bandwidth, using the public
//! impulse-response reconstruction. Tone extrema at different times or
//! frequencies cannot be combined into a physically simultaneous deficit.
use super::{C, Direction, FADE, FS, Stereo, Worst, erb_centres, erb_width};

const WINDOW: usize = 48;
const WINDOWS: usize = FADE + 960 + 1 - WINDOW;

struct Band {
    centre: f64,
    first: usize,
    last: usize,
    left: f64,
    right: f64,
    scale: f64,
}

impl Band {
    fn new(centre: f64, step: usize) -> Self {
        // FFT cells extend half a bin on either side of the tone. Keep
        // the full band even at the two ends of the 2–16 kHz sweep.
        let width = erb_width(centre);
        let lo = (centre - 0.5 * width) / step as f64 + 0.5;
        let hi = (centre + 0.5 * width) / step as f64 + 0.5;
        let first = lo.floor() as usize;
        let last = hi.floor() as usize;
        assert!(first > 0 && first < last && last * step < FS as usize / 2);
        Self {
            centre,
            first,
            last,
            left: 1. - lo.fract(),
            right: hi.fract(),
            scale: 1. / (hi - lo),
        }
    }

    fn power(&self, prefix: &[Stereo]) -> Stereo {
        let l = self.first;
        let r = self.last;
        let v = [0, 1].map(|e| {
            let inner = prefix[r][e] - prefix[l + 1][e];
            let low = self.left * (prefix[l + 1][e] - prefix[l][e]);
            let high = self.right * (prefix[r + 1][e] - prefix[r][e]);
            (inner + low + high) * self.scale
        });
        assert!(v[0] >= 0. && v[1] >= 0.);
        v
    }
}

// Packed FFT of two real signals. A linear power prefix gives constant
// cost per band even for the 5 Hz grid and its overlapping wide bands.
fn accumulate(prefix: &mut [Stereo], start: usize, spectrum: &[C]) {
    let mut sum = [0.; 2];
    prefix[start] = sum;
    for (k, value) in prefix.iter_mut().enumerate().skip(start + 1) {
        let i = k - 1;
        let l = spectrum[i];
        let r = spectrum[spectrum.len() - i].conj();
        sum[0] += (l + r).norm_sqr() * 0.25;
        sum[1] += (l - r).norm_sqr() * 0.25;
        *value = sum;
    }
    assert!(sum.into_iter().all(f64::is_finite));
}

#[derive(Clone)]
struct Track {
    sum: Stereo,
    low: [(f64, usize); 2],
    high: [(f64, usize); 2],
    frames: usize,
}

impl Track {
    fn new() -> Self {
        Self {
            sum: [0.; 2],
            low: [(f64::INFINITY, 0); 2],
            high: [(0., 0); 2],
            frames: 0,
        }
    }

    fn update(&mut self, frame: usize, slot: &mut Stereo, power: Stereo) {
        assert_eq!(self.frames, frame);
        self.frames += 1;
        for e in 0..2 {
            self.sum[e] += power[e] - slot[e];
            if self.frames >= WINDOW {
                let mean = self.sum[e] / WINDOW as f64;
                if mean < self.low[e].0 {
                    self.low[e] = (mean, self.frames - WINDOW);
                }
                if mean > self.high[e].0 {
                    self.high[e] = (mean, self.frames - WINDOW);
                }
            }
        }
        *slot = power;
    }
}

pub(super) struct Screen {
    bands: Vec<Band>,
    start: usize,
    prefix: Vec<Stereo>,
    endpoints: [Vec<Stereo>; 2],
    ring: [Vec<Stereo>; 2],
    tracks: [Vec<Track>; 2],
}

impl Screen {
    pub(super) fn new(step: usize) -> Self {
        let bands: Vec<_> = erb_centres().map(|c| Band::new(c, step)).into();
        let n = bands.len();
        Self {
            start: bands[0].first,
            prefix: vec![[0.; 2]; bands[n - 1].last + 2],
            bands,
            endpoints: std::array::from_fn(|_| vec![[0.; 2]; n]),
            ring: std::array::from_fn(|_| vec![[0.; 2]; n * WINDOW]),
            tracks: std::array::from_fn(|_| vec![Track::new(); n]),
        }
    }

    pub(super) fn endpoint(&mut self, side: usize, spectrum: &[C]) {
        self.ring[side].fill([0.; 2]);
        self.tracks[side].fill(Track::new());
        accumulate(&mut self.prefix, self.start, spectrum);
        for (dst, band) in self.endpoints[side].iter_mut().zip(&self.bands) {
            *dst = band.power(&self.prefix);
        }
    }

    pub(super) fn observe(&mut self, path: usize, frame: usize, spectrum: &[C]) {
        accumulate(&mut self.prefix, self.start, spectrum);
        let at = frame % WINDOW * self.bands.len();
        let ring = &mut self.ring[path][at..at + self.bands.len()];
        for ((track, slot), band) in self.tracks[path].iter_mut().zip(ring).zip(&self.bands) {
            track.update(frame, slot, band.power(&self.prefix));
        }
    }
}

#[derive(Default)]
pub(super) struct Report {
    loss: [Worst; 2],
    rise: [Worst; 2],
    positions: usize,
}

impl Report {
    pub(super) fn add(&mut self, screen: &Screen, d: Direction) {
        self.positions += 1;
        for (index, band) in screen.bands.iter().enumerate() {
            for path in 0..2 {
                let track = &screen.tracks[path][index];
                assert_eq!(track.frames, FADE + 960);
                for ear in 0..2 {
                    let [a, b] = screen.endpoints.each_ref().map(|v| v[index][ear]);
                    let (lo, at) = track.low[ear];
                    let (hi, top) = track.high[ear];
                    let db = |v: f64| {
                        assert!(v.is_finite() && v > 0., "invalid ERB pressure at {d:?}");
                        10. * v.log10()
                    };
                    let [a, b] = [a, b].map(db);
                    let point = |start: usize, power: f64| {
                        format!(
                            "centre_Hz={:.6} width_Hz={:.6} ear={ear} start={start} {d:?} A_dB={a:.5} B_dB={b:.5} fade_dB={:.5}",
                            band.centre,
                            erb_width(band.centre),
                            db(power)
                        )
                    };
                    self.loss[path].record(a.min(b) - db(lo), || point(at, lo));
                    self.rise[path].record(db(hi) - a.max(b), || point(top, hi));
                }
            }
        }
    }

    pub(super) fn report(&self, tag: &str, positions: usize, step: usize) -> bool {
        assert_eq!(positions, self.positions);
        let bands = erb_centres().len();
        let traces = positions * bands * 2;
        println!(
            "G4 {tag} ERB bands={bands} window_frames={WINDOW} windows_per_band_ear={WINDOWS} step_Hz={step}"
        );
        let mut pass = true;
        for (i, name) in ["A->B", "B->A"].into_iter().enumerate() {
            let loss = &self.loss[i];
            let rise = &self.rise[i];
            assert!(traces > 0 && loss.n == traces && rise.n == traces);
            let n = traces * WINDOWS;
            let status = if loss.value < 1.5 { "PASS" } else { "FAIL" };
            pass &= loss.value < 1.5;
            println!(
                "{status} G4 {tag} {name} ERB_loss_dB max={:.7} limit=1.5 n={n} {}",
                loss.value, loss.input
            );
            println!(
                "{status} G4 {tag} {name} ERB_rise_dB max={:.7} limit=2.0 n={n} {}",
                rise.value, rise.input
            );
        }
        pass
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_band_keeps_its_full_width_and_both_ears_at_the_edges() {
        let centres = erb_centres();
        assert_eq!([centres[0], centres[37]], [2000., 16000.]);
        for c in centres.windows(2) {
            let rate = |f: f64| 21.4 * (1. + 0.00437 * f).log10();
            assert!((0.49..0.5).contains(&(rate(c[1]) - rate(c[0]))));
        }
        for step in [5, 25, 50] {
            let mut screen = Screen::new(step);
            let n = FS as usize / step;
            let input = vec![C::new(2., -3.); n];
            screen.endpoint(0, &input);
            for (band, level) in screen.bands.iter().zip(&screen.endpoints[0]) {
                let bins = (band.last - band.first - 1) as f64 + band.left + band.right;
                assert!((bins * step as f64 - erb_width(band.centre)).abs() < 1e-9);
                assert!((level[0] - 4.).abs() < 1e-10 && (level[1] - 9.).abs() < 1e-10);
            }
        }
    }

    #[test]
    fn a_narrow_null_and_a_broad_loss_have_different_band_outcomes() {
        let n = FS as usize / 5;
        let mut spectrum = vec![C::new(1., 1.); n];
        let mut screen = Screen::new(5);
        let k = 19;
        let band = &screen.bands[k];
        let hz = band.centre;
        let bin = (hz / 5.).round() as usize;
        let reset = |spec: &mut [C], i| {
            spec[i] = C::new(0., 1.);
            spec[n - i] = C::new(0., 1.);
        };
        reset(&mut spectrum, bin);
        screen.endpoint(0, &spectrum);
        let [v, r] = screen.endpoints[0][k];
        assert!((v - (1. - 5. / erb_width(hz))).abs() < 1e-10);
        assert!((r - 1.).abs() < 1e-10);
        assert!(-10. * v.log10() < 0.1);
        let edge = screen.bands[k].last;
        for i in bin..=edge {
            reset(&mut spectrum, i);
        }
        screen.endpoint(1, &spectrum);
        assert!(-10. * screen.endpoints[1][k][0].log10() > 1.5);
    }

    #[test]
    fn simultaneous_power_uses_the_weaker_band_and_keeps_cross_block_windows() {
        let mut screen = Screen::new(50);
        let spectrum = |l, r| vec![C::new(l, r); 960];
        let a = spectrum(2., 1.);
        let b = spectrum(1., 2.);
        let loss = spectrum(0.5, 2.);
        screen.endpoint(0, &a);
        screen.endpoint(1, &b);
        for t in 0..FADE + 960 {
            screen.observe(0, t, if (456..504).contains(&t) { &loss } else { &b });
            screen.observe(1, t, &a);
        }
        let mut report = Report::default();
        report.add(&screen, Direction::default());
        assert!((report.loss[0].value - 20. * 2_f64.log10()).abs() < 1e-10);
        assert!(report.loss[0].input.contains("ear=0 start=456 "));
        assert!(!report.report("synthetic_broad_loss", 1, 50));
        assert!(report.loss[1].value.abs() < 1e-10);
        assert!(report.rise.iter().all(|v| v.value.abs() < 1e-10));
    }
}
