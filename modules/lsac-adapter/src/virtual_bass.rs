// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! Conservative subband missing-fundamental prototype, BEFORE spatial FIR.
//! Not a low-shelf boost. Separate subbands reduce (do not eliminate) IMD.

const CHANNELS: usize = 12;
const SAMPLE_RATE: f64 = 48_000.0;
const ENV_FLOOR: f64 = 1e-7;
/// Precomputed 80 ms envelope decay factor: `(-1.0_f64 / (0.080 * SAMPLE_RATE)).exp()`.
const ENV_DECAY: f64 = 0.999_739_617_238_810_2;
/// Matches the harmonic filterbank group delay near the 200 Hz overlap region (~3.65 ms < 7 ms).
const DRY_DELAY_FRAMES: usize = 175;
const LFE_HARMONIC_GAIN: f64 = 2.0;
/// Shared 4th-order Linkwitz-Riley pre-lowpass feeding the subband bank so
/// midrange tones (>= 300 Hz) stay below 0.1% THD without ducking sub-bass.
const PRE_LP_HZ: f64 = 88.0;

#[derive(Clone, Copy)]
struct BiquadBank12 {
    b: [f64; 3],
    a: [f64; 2],
    z0: [f64; CHANNELS],
    z1: [f64; CHANNELS],
}
impl BiquadBank12 {
    fn new(hz: f64, high: bool) -> Self {
        let w = 2. * std::f64::consts::PI * hz / SAMPLE_RATE;
        let c = w.cos();
        let a = w.sin() / 2f64.sqrt();
        let den = 1. + a;
        let b = if high {
            [(1. + c) / 2., -(1. + c), (1. + c) / 2.]
        } else {
            [(1. - c) / 2., 1. - c, (1. - c) / 2.]
        };
        Self {
            b: b.map(|v| v / den),
            a: [-2. * c / den, (1. - a) / den],
            z0: [0.; CHANNELS],
            z1: [0.; CHANNELS],
        }
    }
    #[inline(always)]
    fn run(&mut self, x: [f64; CHANNELS]) -> [f64; CHANNELS] {
        let mut y = [0.; CHANNELS];
        let b0 = self.b[0];
        let b1 = self.b[1];
        let b2 = self.b[2];
        let a0 = self.a[0];
        let a1 = self.a[1];
        for c in 0..CHANNELS {
            let xc = x[c];
            let yc = b0 * xc + self.z0[c];
            self.z0[c] = b1 * xc - a0 * yc + self.z1[c];
            self.z1[c] = b2 * xc - a1 * yc;
            y[c] = yc;
        }
        y
    }
    fn reset(&mut self) {
        self.z0 = [0.; CHANNELS];
        self.z1 = [0.; CHANNELS];
    }
}

struct BandBank12 {
    hp: BiquadBank12,
    lp: [BiquadBank12; 2],
    envelope: [f64; CHANNELS],
    dc: BiquadBank12,
}
impl BandBank12 {
    fn new(lo: f64, hi: f64, dc_hz: f64) -> Self {
        Self {
            hp: BiquadBank12::new(lo, true),
            lp: [BiquadBank12::new(hi, false); 2],
            envelope: [0.; CHANNELS],
            dc: BiquadBank12::new(dc_hz, true),
        }
    }
    #[inline(always)]
    fn harmonic(&mut self, x: [f64; CHANNELS]) -> [f64; CHANNELS] {
        let x = self.hp.run(x);
        let x = self.lp[0].run(x);
        let x = self.lp[1].run(x);
        let mut synth = [0.; CHANNELS];
        for c in 0..CHANNELS {
            let xc = x[c];
            let env = xc.abs().max(self.envelope[c] * ENV_DECAY);
            self.envelope[c] = env;
            let active = env >= ENV_FLOOR;
            let denom = env.max(ENV_FLOOR);
            let u = (xc / denom).clamp(-1., 1.);
            let u2 = u * u;
            let u3 = u2 * u;
            let u4 = u2 * u2;
            let second = 2. * u2 - 1.;
            let third = 4. * u3 - 3. * u;
            let fourth = 8. * u4 - 8. * u2 + 1.;
            let h = env * (0.40 * second + 0.38 * third + 0.22 * fourth);
            synth[c] = if active { h } else { 0. };
        }
        self.dc.run(synth)
    }
    fn reset(&mut self) {
        self.hp.reset();
        for bq in &mut self.lp {
            bq.reset();
        }
        self.envelope = [0.; CHANNELS];
        self.dc.reset();
    }
}

/// 12-channel subband virtual bass generator executed ahead of spatial FIR convolution.
///
/// # Headroom contract
/// `VirtualBass` does not apply an internal 0 dBFS ceiling or per-channel limiter.
/// Dry signals and synthesized harmonics pass linearly in 32-bit float into `Filters::process`,
/// relying on a downstream channel-linked limiter (such as `croksor::output_processing::Processor`)
/// to enforce the final stereo ceiling while preserving inter-channel balance. Callers running
/// `VirtualBass` or `Stage` standalone, or with downstream limiting disabled/bypassed, must manage
/// output headroom externally.
pub struct VirtualBass {
    pre_lp: [BiquadBank12; 2],
    bands: [BandBank12; 4],
    hp: [BiquadBank12; 2],
    shape: BiquadBank12,
    delay: Vec<[f64; CHANNELS]>,
    delay_pos: usize,
    amount: f64,
    protect: bool,
    latency: usize,
}
impl VirtualBass {
    pub fn new(_n: usize, amount: f64, highpass: f64) -> Result<Self, String> {
        if !amount.is_finite()
            || !(0.0..=0.5).contains(&amount)
            || !highpass.is_finite()
            || (highpass != 0. && !(80.0..=180.0).contains(&highpass))
        {
            return Err("Invalid virtual bass parameters".into());
        }
        let protect = highpass != 0.;
        let dc_hz = if protect { highpass } else { 20.0 };
        let latency = if amount == 0. { 0 } else { DRY_DELAY_FRAMES };
        Ok(Self {
            pre_lp: [BiquadBank12::new(PRE_LP_HZ, false); 2],
            bands: [
                BandBank12::new(30., 55., dc_hz),
                BandBank12::new(55., 85., dc_hz),
                BandBank12::new(85., 130., dc_hz),
                BandBank12::new(130., 190., dc_hz),
            ],
            hp: [BiquadBank12::new(highpass.max(80.), true); 2],
            shape: BiquadBank12::new(900., false),
            delay: vec![[0.; CHANNELS]; latency],
            delay_pos: 0,
            amount,
            protect,
            latency,
        })
    }

    pub fn latency_frames(&self) -> usize {
        self.latency
    }

    pub fn reset(&mut self) {
        for bq in &mut self.pre_lp {
            bq.reset();
        }
        for band in &mut self.bands {
            band.reset();
        }
        for bq in &mut self.hp {
            bq.reset();
        }
        self.shape.reset();
        self.delay.fill([0.; CHANNELS]);
        self.delay_pos = 0;
    }

    fn process_protect_only(&mut self, pcm: &mut [f32], n: usize) {
        let mut chunks = pcm[..CHANNELS * n].chunks_exact_mut(n);
        let planes: [&mut [f32]; CHANNELS] = std::array::from_fn(|_| chunks.next().unwrap());
        for i in 0..n {
            let mut x = [0.; CHANNELS];
            for c in 0..CHANNELS {
                x[c] = planes[c][i] as f64;
            }
            let y = self.hp[0].run(x);
            let y = self.hp[1].run(y);
            for c in 0..CHANNELS {
                planes[c][i] = y[c] as f32;
            }
        }
    }

    fn process_harmonics<const PROTECT: bool>(&mut self, pcm: &mut [f32], n: usize) {
        let mut chunks = pcm[..CHANNELS * n].chunks_exact_mut(n);
        let planes: [&mut [f32]; CHANNELS] = std::array::from_fn(|_| chunks.next().unwrap());
        let amount = self.amount;
        let delay = &mut self.delay[..DRY_DELAY_FRAMES];
        let mut delay_pos = self.delay_pos;

        for i in 0..n {
            let mut x = [0.; CHANNELS];
            for c in 0..CHANNELS {
                x[c] = planes[c][i] as f64;
            }

            let pre = self.pre_lp[0].run(x);
            let pre = self.pre_lp[1].run(pre);
            let h0 = self.bands[0].harmonic(pre);
            let h1 = self.bands[1].harmonic(pre);
            let h2 = self.bands[2].harmonic(pre);
            let h3 = self.bands[3].harmonic(pre);
            let mut sum = [0.; CHANNELS];
            for c in 0..CHANNELS {
                sum[c] = h0[c] + h1[c] + h2[c] + h3[c];
            }
            let shaped = self.shape.run(sum);
            let mut h = [0.; CHANNELS];
            for c in 0..CHANNELS {
                h[c] = shaped[c] * amount;
            }

            let dry_in = if PROTECT {
                let protected = self.hp[0].run(x);
                self.hp[1].run(protected)
            } else {
                x
            };
            let dry = delay[delay_pos];
            delay[delay_pos] = dry_in;
            delay_pos += 1;
            if delay_pos == DRY_DELAY_FRAMES {
                delay_pos = 0;
            }

            // LFE FIR is lowpassed. Route only its synthesized upper harmonics to
            // the virtual CENTER before spatial convolution, not after it.
            let lfe_h = h[3] * LFE_HARMONIC_GAIN;
            let mut out = [0.; CHANNELS];
            for c in 0..CHANNELS {
                out[c] = dry[c] + h[c];
            }
            out[2] += lfe_h;
            out[3] = dry[3];
            for c in 0..CHANNELS {
                planes[c][i] = out[c] as f32;
            }
        }
        self.delay_pos = delay_pos;
    }

    pub fn process(&mut self, pcm: &mut [f32], n: usize) {
        if n == 0 || (self.amount == 0. && !self.protect) {
            return;
        }
        assert!(pcm.len() >= CHANNELS * n);
        match (self.amount != 0., self.protect) {
            (false, false) => {}
            (false, true) => self.process_protect_only(pcm, n),
            (true, false) => self.process_harmonics::<false>(pcm, n),
            (true, true) => self.process_harmonics::<true>(pcm, n),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protection_bypass_is_independent_and_bit_exact_when_harmonics_zero() {
        let mut vb = VirtualBass::new(480, 0., 0.).unwrap();
        let mut x: Vec<f32> = (0..5760)
            .map(|i| {
                if i % 7 == 0 {
                    -0.0
                } else {
                    ((i as f32) * 0.17).sin() * 0.1
                }
            })
            .collect();
        let bits: Vec<_> = x.iter().map(|v| v.to_bits()).collect();
        vb.process(&mut x, 480);
        assert_eq!(x.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), bits);
        let mut on = VirtualBass::new(480, 0.26, 0.).unwrap();
        on.process(&mut x, 480);
        assert!(x.iter().all(|x| x.is_finite()));
    }
    fn component(x: &[f32], f: f64) -> f64 {
        let n = x.len();
        let (mut re, mut im) = (0., 0.);
        for (i, &v) in x.iter().enumerate() {
            let w = 2. * std::f64::consts::PI * f * i as f64 / 48000.;
            re += v as f64 * w.cos();
            im += v as f64 * w.sin();
        }
        2. * re.hypot(im) / n as f64
    }
    #[test]
    fn harmonic_band_and_lfe_route_preserve_direction() {
        for source in [0, 3, 7] {
            let mut vb = VirtualBass::new(480, 0.18, 130.).unwrap();
            let mut result = Vec::new();
            for block in 0..200 {
                let mut x = vec![0.; 12 * 480];
                for i in 0..480 {
                    x[source * 480 + i] = (0.1
                        * (2. * std::f64::consts::PI * 100. * (block * 480 + i) as f64 / 48000.)
                            .sin()) as f32;
                }
                vb.process(&mut x, 480);
                if block >= 100 {
                    result.extend_from_slice(
                        &x[(if source == 3 { 2 } else { source }) * 480..(if source == 3 {
                            3
                        } else {
                            source + 1
                        }) * 480],
                    );
                }
                for c in 0..12 {
                    if c != source && !(source == 3 && c == 2) {
                        assert!(x[c * 480..(c + 1) * 480].iter().all(|&v| v == 0.));
                    }
                }
            }
            assert!(component(&result, 300.) > 1e-4);
            assert!(component(&result, 400.) > 1e-5);
            assert!(component(&result, 0.) < 1e-5);
            assert!(result.iter().all(|x| x.is_finite() && x.abs() < 0.2));
        }
    }
    #[test]
    fn bounds_and_silence() {
        assert!(VirtualBass::new(480, f64::NAN, 130.).is_err());
        assert!(VirtualBass::new(480, 0.6, 130.).is_err());
        assert!(VirtualBass::new(480, 0.1, 50.).is_err());
        let mut vb = VirtualBass::new(480, 0.18, 130.).unwrap();
        let mut x = vec![0.; 5760];
        vb.process(&mut x, 480);
        assert!(x.iter().all(|&v| v == 0.));
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>() / x.len() as f64).sqrt()
    }

    #[test]
    fn sub_80hz_lfe_generates_strong_harmonics_with_dry_protection_intact() {
        for (freq, baseline_db, expected_dry_max_db) in [
            (40.0_f64, -38.83_f64, -35.0_f64),
            (50.0_f64, -33.46_f64, -28.0_f64),
        ] {
            let mut vb = VirtualBass::new(480, 0.25, 130.0).unwrap();
            let mut input_ref = Vec::new();
            let mut dry_lfe = Vec::new();
            let mut center_harm = Vec::new();
            for block in 0..100 {
                let mut x = vec![0f32; 12 * 480];
                for i in 0..480 {
                    let s = (0.5
                        * (2. * std::f64::consts::PI * freq * (block * 480 + i) as f64
                            / SAMPLE_RATE)
                            .sin()) as f32;
                    x[3 * 480 + i] = s;
                    if block >= 50 {
                        input_ref.push(s);
                    }
                }
                vb.process(&mut x, 480);
                if block >= 50 {
                    dry_lfe.extend_from_slice(&x[3 * 480..4 * 480]);
                    center_harm.extend_from_slice(&x[2 * 480..3 * 480]);
                }
            }
            let in_rms = rms(&input_ref);
            let dry_db = 20.0 * (rms(&dry_lfe).max(1e-12) / in_rms).log10();
            let harm_db = 20.0 * (rms(&center_harm).max(1e-12) / in_rms).log10();
            assert!(
                dry_db < expected_dry_max_db,
                "{freq} Hz dry LFE protection degraded: {dry_db:.2} dB"
            );
            assert!(
                harm_db >= baseline_db + 15.0,
                "{freq} Hz Center harmonics {harm_db:.2} dB did not exceed baseline {baseline_db:.2} dB by >= 15 dB"
            );
        }
    }

    #[test]
    fn phase_sweep_200hz_comb_variation_within_2db() {
        for (amp1, amp2) in [(0.5_f64, 0.5_f64), (0.5, 0.25), (0.5, 0.1)] {
            let mut min_mag = f64::INFINITY;
            let mut max_mag = 0.0_f64;
            for deg in (0..360).step_by(15) {
                let phi = (deg as f64).to_radians();
                let mut vb = VirtualBass::new(480, 0.5, 130.0).unwrap();
                let mut steady = Vec::new();
                for block in 0..30 {
                    let mut x = vec![0f32; 12 * 480];
                    for (i, sample) in x.iter_mut().enumerate().take(480) {
                        let t = (block * 480 + i) as f64 / SAMPLE_RATE;
                        let s = amp1 * (2. * std::f64::consts::PI * 100. * t).sin()
                            + amp2 * (2. * std::f64::consts::PI * 200. * t + phi).sin();
                        *sample = s as f32;
                    }
                    vb.process(&mut x, 480);
                    if block >= 15 {
                        steady.extend_from_slice(&x[..480]);
                    }
                }
                let mag = component(&steady, 200.0);
                min_mag = min_mag.min(mag);
                max_mag = max_mag.max(mag);
            }
            let swing_db = 20.0 * (max_mag / min_mag).log10();
            assert!(
                swing_db <= 2.0,
                "200 Hz phase sweep ({amp1}+{amp2}) swing {swing_db:.2} dB exceeds 2.0 dB"
            );
        }
    }

    fn thd_percent(x: &[f32], freq: f64) -> f64 {
        let fundamental = component(x, freq);
        assert!(
            fundamental > 1e-6,
            "fundamental at {freq} Hz unexpectedly tiny: {fundamental}"
        );
        let mut harmonic_sq = 0.0;
        let mut k = 2;
        while (k as f64) * freq < SAMPLE_RATE * 0.5 {
            let hk = component(x, (k as f64) * freq);
            harmonic_sq += hk * hk;
            k += 1;
        }
        100.0 * harmonic_sq.sqrt() / fundamental
    }

    #[test]
    fn full_scale_center_and_lfe_preserve_finite_headroom() {
        for (amount, highpass) in [(0.5, 130.0), (0.5, 0.0), (0.25, 130.0)] {
            let mut vb = VirtualBass::new(480, amount, highpass).unwrap();
            let mut peak = 0.0_f32;
            for block in 0..30 {
                let mut x = vec![0f32; 12 * 480];
                for i in 0..480 {
                    let s = (2. * std::f64::consts::PI * 60. * (block * 480 + i) as f64
                        / SAMPLE_RATE)
                        .sin() as f32;
                    x[2 * 480 + i] = s;
                    x[3 * 480 + i] = s;
                }
                vb.process(&mut x, 480);
                for &v in &x {
                    assert!(v.is_finite());
                    peak = peak.max(v.abs());
                }
            }
            // Without internal soft_limit, full-scale Center + LFE harmonics pass
            // linearly in float headroom for downstream channel-linked limiting.
            assert!(
                peak.is_finite() && peak > 0.0 && peak < 4.0,
                "Full-scale Center+LFE peak {peak} out of expected finite headroom (amount={amount}, highpass={highpass})"
            );
        }
    }

    #[test]
    fn full_scale_lfe_and_1khz_fl_stay_clean_without_soft_limit() {
        // 0 dBFS 60 Hz LFE tone (c == 3): dry LFE passes unmodified.
        {
            let mut vb = VirtualBass::new(480, 0.25, 0.0).unwrap();
            let mut steady = Vec::new();
            for block in 0..200 {
                let mut x = vec![0f32; 12 * 480];
                for i in 0..480 {
                    x[3 * 480 + i] = (2. * std::f64::consts::PI * 60. * (block * 480 + i) as f64
                        / SAMPLE_RATE)
                        .sin() as f32;
                }
                vb.process(&mut x, 480);
                if block >= 100 {
                    steady.extend_from_slice(&x[3 * 480..4 * 480]);
                }
            }
            let thd = thd_percent(&steady, 60.0);
            let gain_db = 20.0 * component(&steady, 60.0).log10();
            assert!(
                thd < 0.001,
                "0 dBFS 60 Hz LFE THD {thd:.6}% exceeded 0.001%"
            );
            assert!(
                gain_db.abs() < 0.01,
                "0 dBFS 60 Hz LFE gain error {gain_db:.4} dB exceeded 0.01 dB"
            );
        }

        // 0 dBFS 1 kHz FL tone (c == 0) with highpass = 0.0 and highpass = 130.0.
        for highpass in [0.0, 130.0] {
            let mut vb = VirtualBass::new(480, 0.25, highpass).unwrap();
            let mut bypass = VirtualBass::new(480, 0.0, highpass).unwrap();
            let mut steady = Vec::new();
            let mut steady_ref = Vec::new();
            for block in 0..200 {
                let mut x = vec![0f32; 12 * 480];
                for (i, sample) in x.iter_mut().enumerate().take(480) {
                    *sample = (2. * std::f64::consts::PI * 1000. * (block * 480 + i) as f64
                        / SAMPLE_RATE)
                        .sin() as f32;
                }
                let mut x_ref = x.clone();
                vb.process(&mut x, 480);
                bypass.process(&mut x_ref, 480);
                if block >= 100 {
                    steady.extend_from_slice(&x[..480]);
                    steady_ref.extend_from_slice(&x_ref[..480]);
                }
            }
            let thd = thd_percent(&steady, 1000.0);
            let gain_err_db = (20.0
                * (component(&steady, 1000.0) / component(&steady_ref, 1000.0)).log10())
            .abs();
            assert!(
                thd < 0.05,
                "0 dBFS 1 kHz FL (highpass={highpass}) THD {thd:.6}% exceeded 0.05%"
            );
            assert!(
                gain_err_db < 0.01,
                "0 dBFS 1 kHz FL (highpass={highpass}) gain error {gain_err_db:.4} dB exceeded 0.01 dB"
            );
        }
    }

    #[test]
    fn midrange_tones_stay_below_0_1_percent_thd() {
        let amp = 0.1_f64; // -20 dBFS
        for freq in [300.0, 400.0, 500.0, 750.0, 1000.0] {
            let mut vb = VirtualBass::new(480, 0.25, 0.0).unwrap();
            let mut steady = Vec::new();
            for block in 0..200 {
                let mut x = vec![0f32; 12 * 480];
                for (i, sample) in x.iter_mut().enumerate().take(480) {
                    *sample = (amp
                        * (2. * std::f64::consts::PI * freq * (block * 480 + i) as f64
                            / SAMPLE_RATE)
                            .sin()) as f32;
                }
                vb.process(&mut x, 480);
                if block >= 100 {
                    steady.extend_from_slice(&x[..480]);
                }
            }
            let thd = thd_percent(&steady, freq);
            assert!(
                thd < 0.1,
                "-20 dBFS {freq} Hz FL THD {thd:.5}% exceeded 0.1%"
            );
        }
    }

    #[test]
    fn low_level_tone_preserves_chebyshev_gain_law() {
        let measure = |amp: f64| -> (f64, f64) {
            let mut vb = VirtualBass::new(480, 0.25, 130.0).unwrap();
            let mut steady = Vec::new();
            for block in 0..30 {
                let mut x = vec![0f32; 12 * 480];
                for i in 0..480 {
                    let s = amp
                        * (2. * std::f64::consts::PI * 100. * (block * 480 + i) as f64
                            / SAMPLE_RATE)
                            .sin();
                    x[3 * 480 + i] = s as f32;
                }
                vb.process(&mut x, 480);
                if block >= 15 {
                    steady.extend_from_slice(&x[2 * 480..3 * 480]);
                }
            }
            (
                component(&steady, 200.0) / amp,
                component(&steady, 300.0) / amp,
            )
        };
        let (ref2, ref3) = measure(1e-3);
        let (low2, low3) = measure(1e-5);
        let diff2 = (20.0 * (low2 / ref2).log10()).abs();
        let diff3 = (20.0 * (low3 / ref3).log10()).abs();
        assert!(
            diff2 <= 1.0,
            "2nd harmonic gain-law diff {diff2:.3} dB > 1.0 dB"
        );
        assert!(
            diff3 <= 1.0,
            "3rd harmonic gain-law diff {diff3:.3} dB > 1.0 dB"
        );
    }

    #[test]
    fn latency_frames_matches_active_and_bypass_states() {
        assert_eq!(VirtualBass::new(480, 0.0, 0.0).unwrap().latency_frames(), 0);
        assert_eq!(
            VirtualBass::new(480, 0.0, 130.0).unwrap().latency_frames(),
            0
        );
        let active = VirtualBass::new(480, 0.25, 130.0).unwrap().latency_frames();
        assert!(
            active > 0 && active < 336,
            "latency {active} frames must be > 0 and < 7 ms (336 frames)"
        );
    }

    #[derive(Clone, Copy)]
    struct ScalarBiquad {
        b: [f64; 3],
        a: [f64; 2],
        z: [f64; 2],
    }
    impl ScalarBiquad {
        fn new(hz: f64, high: bool) -> Self {
            let w = 2. * std::f64::consts::PI * hz / SAMPLE_RATE;
            let c = w.cos();
            let a = w.sin() / 2f64.sqrt();
            let den = 1. + a;
            let b = if high {
                [(1. + c) / 2., -(1. + c), (1. + c) / 2.]
            } else {
                [(1. - c) / 2., 1. - c, (1. - c) / 2.]
            };
            Self {
                b: b.map(|v| v / den),
                a: [-2. * c / den, (1. - a) / den],
                z: [0.; 2],
            }
        }
        fn run(&mut self, x: f64) -> f64 {
            let y = self.b[0] * x + self.z[0];
            self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
            self.z[1] = self.b[2] * x - self.a[1] * y;
            y
        }
    }

    struct ScalarBand {
        hp: ScalarBiquad,
        lp: [ScalarBiquad; 2],
        envelope: f64,
        dc: ScalarBiquad,
    }
    impl ScalarBand {
        fn new(lo: f64, hi: f64, dc_hz: f64) -> Self {
            Self {
                hp: ScalarBiquad::new(lo, true),
                lp: [ScalarBiquad::new(hi, false); 2],
                envelope: 0.,
                dc: ScalarBiquad::new(dc_hz, true),
            }
        }
        fn harmonic(&mut self, x: f64) -> f64 {
            let x = self.hp.run(x);
            let x = self.lp[0].run(x);
            let x = self.lp[1].run(x);
            self.envelope = x
                .abs()
                .max(self.envelope * (-1f64 / (0.080 * SAMPLE_RATE)).exp());
            if self.envelope < ENV_FLOOR {
                return self.dc.run(0.);
            }
            let u = (x / self.envelope.max(ENV_FLOOR)).clamp(-1., 1.);
            let second = 2. * u * u - 1.;
            let third = 4. * u * u * u - 3. * u;
            let fourth = 8. * u.powi(4) - 8. * u * u + 1.;
            self.dc
                .run(self.envelope * (0.40 * second + 0.38 * third + 0.22 * fourth))
        }
    }

    struct ScalarChannel {
        pre_lp: [ScalarBiquad; 2],
        bands: [ScalarBand; 4],
        hp: [ScalarBiquad; 2],
        shape: ScalarBiquad,
        delay: Vec<f64>,
        delay_pos: usize,
    }
    impl ScalarChannel {
        fn delay_dry(&mut self, dry: f64) -> f64 {
            if self.delay.is_empty() {
                return dry;
            }
            let out = self.delay[self.delay_pos];
            self.delay[self.delay_pos] = dry;
            self.delay_pos += 1;
            if self.delay_pos == self.delay.len() {
                self.delay_pos = 0;
            }
            out
        }
    }

    struct ScalarReferenceVirtualBass {
        channels: Vec<ScalarChannel>,
        amount: f64,
        protect: bool,
        lfe_harmonics: Vec<f64>,
        center_sum: Vec<f64>,
    }
    impl ScalarReferenceVirtualBass {
        fn new(n: usize, amount: f64, highpass: f64) -> Self {
            let protect = highpass != 0.;
            let dc_hz = if protect { highpass } else { 20.0 };
            let latency = if amount == 0. { 0 } else { DRY_DELAY_FRAMES };
            Self {
                channels: (0..CHANNELS)
                    .map(|_| ScalarChannel {
                        pre_lp: [ScalarBiquad::new(PRE_LP_HZ, false); 2],
                        bands: [
                            ScalarBand::new(30., 55., dc_hz),
                            ScalarBand::new(55., 85., dc_hz),
                            ScalarBand::new(85., 130., dc_hz),
                            ScalarBand::new(130., 190., dc_hz),
                        ],
                        hp: [ScalarBiquad::new(highpass.max(80.), true); 2],
                        shape: ScalarBiquad::new(900., false),
                        delay: vec![0.; latency],
                        delay_pos: 0,
                    })
                    .collect(),
                amount,
                protect,
                lfe_harmonics: vec![0.; n],
                center_sum: vec![0.; n],
            }
        }
        fn process(&mut self, pcm: &mut [f32], n: usize) {
            if self.amount == 0. && !self.protect {
                return;
            }
            self.lfe_harmonics.fill(0.);
            for c in 0..CHANNELS {
                let channel = &mut self.channels[c];
                for i in 0..n {
                    let x = pcm[c * n + i] as f64;
                    let h = if self.amount == 0. {
                        0.
                    } else {
                        let pre = channel.pre_lp[0].run(x);
                        let pre = channel.pre_lp[1].run(pre);
                        channel.shape.run(
                            channel
                                .bands
                                .iter_mut()
                                .map(|b| b.harmonic(pre))
                                .sum::<f64>(),
                        ) * self.amount
                    };
                    let dry = if self.protect {
                        let protected = channel.hp[0].run(x);
                        channel.hp[1].run(protected)
                    } else {
                        x
                    };
                    let dry = channel.delay_dry(dry);
                    if c == 3 {
                        self.lfe_harmonics[i] = h * LFE_HARMONIC_GAIN;
                        pcm[c * n + i] = dry as f32;
                    } else if c == 2 {
                        if self.amount == 0. {
                            pcm[c * n + i] = dry as f32;
                        } else {
                            self.center_sum[i] = dry + h;
                        }
                    } else {
                        pcm[c * n + i] = (dry + h) as f32;
                    }
                }
            }
            if self.amount != 0. {
                for i in 0..n {
                    pcm[2 * n + i] = (self.center_sum[i] + self.lfe_harmonics[i]) as f32;
                }
            }
        }
    }

    #[test]
    fn soa_matches_scalar_reference_across_all_four_modes() {
        assert!(
            (ENV_DECAY - (-1f64 / (0.080 * SAMPLE_RATE)).exp()).abs() < 1e-15,
            "ENV_DECAY constant drifted from runtime exp()"
        );

        let n = 480;
        let silent_channels = [4usize, 9, 11];
        let modes = [
            ("bypass", 0.0, 0.0),
            ("protect-only", 0.0, 100.0),
            ("harmonics-only", 0.25, 0.0),
            ("full", 0.25, 100.0),
        ];

        for (label, amount, highpass) in modes {
            let mut soa = VirtualBass::new(n, amount, highpass).unwrap();
            let mut reference = ScalarReferenceVirtualBass::new(n, amount, highpass);
            let mut max_abs_diff = 0.0_f64;

            for block in 0..12 {
                let mut pcm_soa = vec![0.0_f32; CHANNELS * n];
                for c in 0..CHANNELS {
                    if silent_channels.contains(&c) {
                        continue;
                    }
                    let freq = 42.0 + (c as f64) * 19.0;
                    for i in 0..n {
                        let sample_idx = block * n + i;
                        let t = sample_idx as f64 / SAMPLE_RATE;
                        let s = if label == "bypass" && i % 11 == 0 {
                            -0.0_f32
                        } else {
                            (0.35 * (2.0 * std::f64::consts::PI * freq * t).sin()
                                + 0.15 * (2.0 * std::f64::consts::PI * (freq * 2.3) * t).cos())
                                as f32
                        };
                        pcm_soa[c * n + i] = s;
                    }
                }
                let mut pcm_ref = pcm_soa.clone();
                let orig_bits: Vec<u32> = pcm_soa.iter().map(|v| v.to_bits()).collect();

                soa.process(&mut pcm_soa, n);
                reference.process(&mut pcm_ref, n);

                if label == "bypass" {
                    assert_eq!(
                        pcm_soa.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                        orig_bits,
                        "bypass mode must be bit-exact (including -0.0)"
                    );
                }

                for &sc in &silent_channels {
                    for i in 0..n {
                        let v = pcm_soa[sc * n + i];
                        assert!(
                            v == 0.0 && v.to_bits() == 0.0_f32.to_bits(),
                            "{label}: silent channel {sc} at frame {i} was {v:?} (bits={:#x})",
                            v.to_bits()
                        );
                    }
                }

                for (idx, (&a, &b)) in pcm_soa.iter().zip(&pcm_ref).enumerate() {
                    assert!(a.is_finite(), "{label}: non-finite SoA output at {idx}");
                    max_abs_diff = max_abs_diff.max((a as f64 - b as f64).abs());
                }
            }

            assert!(
                max_abs_diff < 1e-6,
                "{label}: SoA vs scalar max_abs_diff {max_abs_diff:.3e} >= 1e-6"
            );
        }
    }
}
