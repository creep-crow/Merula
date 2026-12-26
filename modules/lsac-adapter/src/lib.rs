// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! Experimental measured-device 12-to-2 FIR renderer; loaded before capture.
use rustfft::{Fft, FftPlanner, num_complex::Complex32 as C};
use std::sync::Arc;
/// Identical post-render stage shared by ROAR and LIRA virtual 7.1.4 output.
///
/// # Headroom contract
/// Both `VirtualBass::process` and `Filters::process` operate linearly in 32-bit float
/// without an internal 0 dBFS clamp. In `Merula`, the downstream channel-linked
/// lookahead limiter in `croksor::output_processing::Processor` manages final stereo headroom.
/// Callers running `Stage` standalone or with output limiting disabled/bypassed will see
/// unclamped float peaks above 0 dBFS and must manage headroom externally.
pub struct Stage {
    filters: Filters,
    bass: Option<crate::virtual_bass::VirtualBass>,
    n: usize,
}
impl Stage {
    pub fn alignment_delay(&self) -> usize {
        self.filters.alignment_delay + self.bass.as_ref().map_or(0, |b| b.latency_frames())
    }
    pub fn new(
        path: &str,
        n: usize,
        bass: bool,
        amount: f64,
        highpass: f64,
    ) -> Result<Self, String> {
        Ok(Self {
            filters: Filters::load(path, n)?,
            bass: if bass {
                Some(crate::virtual_bass::VirtualBass::new(n, amount, highpass)?)
            } else {
                None
            },
            n,
        })
    }
    pub fn process(&mut self, input: &mut [f32]) -> &[f32] {
        if let Some(bass) = &mut self.bass {
            bass.process(input, self.n);
        }
        self.filters.process(input)
    }
    pub fn reset(&mut self) {
        self.filters.reset();
        if let Some(bass) = &mut self.bass {
            bass.reset();
        }
    }
    pub fn tail_frames(&self) -> usize {
        self.filters.taps - 1
            + self
                .bass
                .as_ref()
                .map_or(0, |b| 10 * self.n + b.latency_frames())
    }
    pub fn tail(&mut self) -> Vec<f32> {
        if self.bass.is_none() {
            return self.filters.tail();
        }
        let mut remain = self.tail_frames();
        let mut out = Vec::with_capacity(remain * 2);
        let mut zero = vec![0.; 12 * self.n];
        while remain > 0 {
            zero.fill(0.);
            let n = self.n;
            let pcm = self.process(&mut zero);
            let take = remain.min(n);
            for i in 0..take {
                out.push(pcm[i]);
                out.push(pcm[n + i]);
            }
            remain -= take;
        }
        out
    }
}
pub struct Filters {
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    /// Contiguous half-spectrum dual-ear filter coefficients: 12 * (size / 2 + 1) pairs of [L, R],
    /// with the inverse FFT scale factor (1.0 / size) folded in.
    h: Vec<[C; 2]>,
    history: [Vec<f32>; 12],
    buf: Vec<C>,
    xa: Vec<C>,
    xb: Vec<C>,
    acc_l: Vec<C>,
    acc_r: Vec<C>,
    scratch: Vec<C>,
    output: Vec<f32>,
    n: usize,
    size: usize,
    taps: usize,
    alignment_delay: usize,
}
impl Filters {
    pub fn load(path: &str, n: usize) -> Result<Self, String> {
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        if data.len() < 24 || &data[..8] != b"NSPNBF01" {
            return Err("Notebook filter header".into());
        }
        let word = |at| u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        let taps = word(16);
        if word(8) != 48000
            || word(12) != 12
            || word(20) != 0
            || !(32..=4096).contains(&taps)
            || data.len() != 24 + 24 * taps * 4
        {
            return Err("Notebook filter dimensions".into());
        }
        let size = (n + taps - 1).next_power_of_two();
        let half = size / 2 + 1;
        let inv_size = 1.0 / size as f32;
        let mut planner = FftPlanner::new();
        let fft = planner.plan_fft_forward(size);
        let ifft = planner.plan_fft_inverse(size);
        let scratch_len = fft
            .get_inplace_scratch_len()
            .max(ifft.get_inplace_scratch_len());
        let mut scratch = vec![C::default(); scratch_len];
        let mut h = vec![[C::default(); 2]; 12 * half];
        let mut direct_energy = vec![0f32; taps];
        let mut v = vec![C::default(); size];
        for k in 0..24 {
            v.fill(C::default());
            let mut l1 = 0.;
            for t in 0..taps {
                let at = 24 + (k * taps + t) * 4;
                let f = f32::from_le_bytes(data[at..at + 4].try_into().unwrap());
                if !f.is_finite() {
                    return Err("Nonfinite notebook filter".into());
                }
                l1 += f.abs();
                v[t].re = f;
                if k == 0 || k == 13 {
                    direct_energy[t] += f * f;
                }
            }
            if l1 > 32. {
                return Err("Notebook filter gain exceeds bound".into());
            }
            fft.process_with_scratch(&mut v, &mut scratch);
            let ear = k / 12;
            let c = k % 12;
            let dst = &mut h[c * half..(c + 1) * half];
            for (slot, &bin) in dst.iter_mut().zip(&v[..half]) {
                slot[ear] = C::new(bin.re * inv_size, bin.im * inv_size);
            }
        }
        let alignment_delay = direct_energy
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap_or(0);
        Ok(Self {
            fft,
            ifft,
            h,
            history: std::array::from_fn(|_| vec![0.; taps - 1]),
            buf: vec![C::default(); size],
            xa: vec![C::default(); half],
            xb: vec![C::default(); half],
            acc_l: vec![C::default(); half],
            acc_r: vec![C::default(); half],
            scratch,
            output: vec![0.; 2 * n],
            n,
            size,
            taps,
            alignment_delay,
        })
    }
    #[inline]
    fn update_history(hist: &mut [f32], ch_in: &[f32], n: usize, keep: usize) {
        if n >= keep {
            hist.copy_from_slice(&ch_in[n - keep..]);
        } else {
            hist.copy_within(n.., 0);
            hist[keep - n..].copy_from_slice(ch_in);
        }
    }
    #[inline]
    fn accumulate_channel(x: &[C], h: &[[C; 2]], acc_l: &mut [C], acc_r: &mut [C]) {
        for (((&xk, &[hl, hr]), al), ar) in x.iter().zip(h).zip(acc_l).zip(acc_r) {
            *al += xk * hl;
            *ar += xk * hr;
        }
    }
    /// Planar input and output, zero allocations on the render worker.
    pub fn process(&mut self, input: &[f32]) -> &[f32] {
        let n = self.n;
        let keep = self.taps - 1;
        let size = self.size;
        let half_n = size / 2;
        let half = half_n + 1;

        self.acc_l.fill(C::default());
        self.acc_r.fill(C::default());

        for pair in 0..6 {
            let c0 = pair * 2;
            let c1 = c0 + 1;
            let in0 = &input[c0 * n..(c0 + 1) * n];
            let in1 = &input[c1 * n..(c1 + 1) * n];

            for ((dst, &h0), &h1) in self.buf[..keep]
                .iter_mut()
                .zip(&self.history[c0])
                .zip(&self.history[c1])
            {
                *dst = C::new(h0, h1);
            }
            for ((dst, &s0), &s1) in self.buf[keep..keep + n].iter_mut().zip(in0).zip(in1) {
                *dst = C::new(s0, s1);
            }
            self.buf[keep + n..].fill(C::default());

            // Last keep samples of history concatenated with this block.
            Self::update_history(&mut self.history[c0], in0, n, keep);
            Self::update_history(&mut self.history[c1], in1, n, keep);

            self.fft
                .process_with_scratch(&mut self.buf, &mut self.scratch);

            // Unpack Hermitian half-spectra (0..=size/2) for channels c0 and c1.
            self.xa[0] = C::new(self.buf[0].re, 0.0);
            self.xb[0] = C::new(self.buf[0].im, 0.0);
            self.xa[half_n] = C::new(self.buf[half_n].re, 0.0);
            self.xb[half_n] = C::new(self.buf[half_n].im, 0.0);
            for k in 1..half_n {
                let z = self.buf[k];
                let w = self.buf[size - k];
                self.xa[k] = C::new(0.5 * (z.re + w.re), 0.5 * (z.im - w.im));
                self.xb[k] = C::new(0.5 * (z.im + w.im), 0.5 * (w.re - z.re));
            }

            // Channel-outer, bin-inner fused dual-ear MACs over 0..=size/2.
            Self::accumulate_channel(
                &self.xa,
                &self.h[c0 * half..(c0 + 1) * half],
                &mut self.acc_l,
                &mut self.acc_r,
            );
            Self::accumulate_channel(
                &self.xb,
                &self.h[c1 * half..(c1 + 1) * half],
                &mut self.acc_l,
                &mut self.acc_r,
            );
        }

        // Pack accumulated left and right ear half-spectra into one full conjugate-symmetric
        // spectrum: Y[k] = L[k] + i * R[k], Y[size - k] = L[k]* + i * R[k]*.
        self.buf[0] = C::new(self.acc_l[0].re, self.acc_r[0].re);
        self.buf[half_n] = C::new(self.acc_l[half_n].re, self.acc_r[half_n].re);
        for k in 1..half_n {
            let l = self.acc_l[k];
            let r = self.acc_r[k];
            self.buf[k] = C::new(l.re - r.im, l.im + r.re);
            self.buf[size - k] = C::new(l.re + r.im, r.re - l.im);
        }

        self.ifft
            .process_with_scratch(&mut self.buf, &mut self.scratch);

        let (out_l, out_r) = self.output.split_at_mut(n);
        for ((dl, dr), &y) in out_l
            .iter_mut()
            .zip(out_r.iter_mut())
            .zip(&self.buf[keep..keep + n])
        {
            *dl = y.re;
            *dr = y.im;
        }
        &self.output
    }
    pub fn reset(&mut self) {
        for ch in &mut self.history {
            ch.fill(0.);
        }
    }
    pub fn tail(&mut self) -> Vec<f32> {
        let zero = vec![0.; 12 * self.n];
        let mut result = Vec::new();
        let mut remain = self.taps - 1;
        while remain > 0 {
            let n = self.n;
            let pcm = self.process(&zero);
            let take = remain.min(n);
            for i in 0..take {
                result.push(pcm[i]);
                result.push(pcm[n + i]);
            }
            remain -= take;
        }
        result
    }
}

pub mod loudness;
mod virtual_bass;

#[cfg(test)]
mod tests {
    use super::*;

    fn write_test_filter(taps: usize, peak_tap: usize) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "nsp_lsac_test_{}_{}_{}.nbf",
            std::process::id(),
            taps,
            peak_tap
        ));
        let mut bytes = Vec::with_capacity(24 + 24 * taps * 4);
        bytes.extend_from_slice(b"NSPNBF01");
        bytes.extend_from_slice(&48000u32.to_le_bytes());
        bytes.extend_from_slice(&12u32.to_le_bytes());
        bytes.extend_from_slice(&(taps as u32).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        for k in 0..24 {
            for t in 0..taps {
                let sample = if (k == 0 || k == 13) && t == peak_tap {
                    1.0f32
                } else {
                    0.0f32
                };
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
        }
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn stage_alignment_delay_and_tail_include_active_virtual_bass_latency() {
        let path = write_test_filter(64, 17);
        let path_str = path.to_str().unwrap();

        let off = Stage::new(path_str, 480, false, 0.25, 130.0).unwrap();
        assert_eq!(off.alignment_delay(), 17);
        assert_eq!(off.tail_frames(), 63);

        let bypassed = Stage::new(path_str, 480, true, 0.0, 0.0).unwrap();
        assert_eq!(bypassed.alignment_delay(), 17);
        assert_eq!(bypassed.tail_frames(), 63 + 10 * 480);

        let mut active = Stage::new(path_str, 480, true, 0.25, 130.0).unwrap();
        let vb_latency = crate::virtual_bass::VirtualBass::new(480, 0.25, 130.0)
            .unwrap()
            .latency_frames();
        assert!(vb_latency > 0 && vb_latency < 336);
        assert_eq!(active.alignment_delay(), 17 + vb_latency);
        assert_eq!(active.tail_frames(), 63 + 10 * 480 + vb_latency);
        let tail = active.tail();
        assert_eq!(tail.len(), active.tail_frames() * 2);

        let _ = std::fs::remove_file(path);
    }

    fn assert_overlap_save_delay_continuity(taps: usize, peak_tap: usize, n: usize, blocks: usize) {
        let path = write_test_filter(taps, peak_tap);
        let mut filters = Filters::load(path.to_str().unwrap(), n).unwrap();

        let total = blocks * n;
        let ch0: Vec<f32> = (0..total).map(|i| ((i + 1) as f32) * 0.01).collect();
        let ch1: Vec<f32> = (0..total).map(|i| -((i + 1) as f32) * 0.005).collect();
        let mut input = vec![0.0f32; 12 * n];

        for b in 0..blocks {
            input.fill(0.0);
            let base = b * n;
            input[..n].copy_from_slice(&ch0[base..base + n]);
            input[n..2 * n].copy_from_slice(&ch1[base..base + n]);

            let out = filters.process(&input);
            for t in 0..n {
                let global_t = base + t;
                let expected_l = if global_t >= peak_tap {
                    ch0[global_t - peak_tap]
                } else {
                    0.0
                };
                let expected_r = if global_t >= peak_tap {
                    ch1[global_t - peak_tap]
                } else {
                    0.0
                };
                assert!(
                    (out[t] - expected_l).abs() < 1e-4,
                    "left mismatch at n={n}, global_t={global_t}: got {}, expected {expected_l}",
                    out[t]
                );
                assert!(
                    (out[n + t] - expected_r).abs() < 1e-4,
                    "right mismatch at n={n}, global_t={global_t}: got {}, expected {expected_r}",
                    out[n + t]
                );
            }
        }

        let tail = filters.tail();
        assert_eq!(tail.len(), (taps - 1) * 2);
        for t in 0..(taps - 1) {
            let global_t = total + t;
            let expected_l = if global_t >= peak_tap && global_t - peak_tap < total {
                ch0[global_t - peak_tap]
            } else {
                0.0
            };
            let expected_r = if global_t >= peak_tap && global_t - peak_tap < total {
                ch1[global_t - peak_tap]
            } else {
                0.0
            };
            assert!(
                (tail[2 * t] - expected_l).abs() < 1e-4,
                "tail left mismatch at n={n}, t={t}: got {}, expected {expected_l}",
                tail[2 * t]
            );
            assert!(
                (tail[2 * t + 1] - expected_r).abs() < 1e-4,
                "tail right mismatch at n={n}, t={t}: got {}, expected {expected_r}",
                tail[2 * t + 1]
            );
        }

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn filters_process_preserves_history_when_block_exceeds_keep() {
        // taps = 64 => keep = 63; n = 96 > keep exercises the self.n >= keep branch.
        assert_overlap_save_delay_continuity(64, 40, 96, 4);
    }

    #[test]
    fn filters_process_preserves_history_when_block_shorter_than_keep() {
        // taps = 64 => keep = 63; n = 16 < keep exercises the shift + append branch.
        assert_overlap_save_delay_continuity(64, 50, 16, 8);
    }

    fn write_channel_routing_filter(taps: usize, peak_tap: usize) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "nsp_lsac_thd_test_{}_{}_{}.nbf",
            std::process::id(),
            taps,
            peak_tap
        ));
        let mut bytes = Vec::with_capacity(24 + 24 * taps * 4);
        bytes.extend_from_slice(b"NSPNBF01");
        bytes.extend_from_slice(&48000u32.to_le_bytes());
        bytes.extend_from_slice(&12u32.to_le_bytes());
        bytes.extend_from_slice(&(taps as u32).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        for k in 0..24 {
            for t in 0..taps {
                // FL (c=0) -> Left (k=0), LFE (c=3) -> Left (k=3), FR (c=1) -> Right (k=13),
                // Center (c=2) -> Right (k=14) so dry LFE on Left is isolated from Center harmonics.
                let sample = if (k == 0 || k == 3 || k == 13 || k == 14) && t == peak_tap {
                    1.0f32
                } else {
                    0.0f32
                };
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
        }
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn dft_component(x: &[f32], f: f64) -> f64 {
        let n = x.len();
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for (i, &v) in x.iter().enumerate() {
            let w = 2.0 * std::f64::consts::PI * f * i as f64 / 48_000.0;
            re += v as f64 * w.cos();
            im += v as f64 * w.sin();
        }
        2.0 * re.hypot(im) / n as f64
    }

    fn thd_percent(x: &[f32], freq: f64) -> f64 {
        let f1 = dft_component(x, freq);
        assert!(f1 > 1e-6, "fundamental at {freq} Hz too small: {f1}");
        let mut h_sq = 0.0;
        let mut k = 2;
        while (k as f64) * freq < 24_000.0 {
            let hk = dft_component(x, (k as f64) * freq);
            h_sq += hk * hk;
            k += 1;
        }
        100.0 * h_sq.sqrt() / f1
    }

    #[test]
    fn stage_process_preserves_full_scale_lfe_and_1khz_fl_fidelity() {
        let path = write_channel_routing_filter(64, 16);
        let path_str = path.to_str().unwrap();

        // 0 dBFS 60 Hz LFE tone (amount = 0.25, highpass = 0.0)
        {
            let mut active = Stage::new(path_str, 480, true, 0.25, 0.0).unwrap();
            let mut bypass = Stage::new(path_str, 480, false, 0.0, 0.0).unwrap();
            let mut out_active = Vec::new();
            let mut out_bypass = Vec::new();
            for block in 0..200 {
                let mut x_active = vec![0.0_f32; 12 * 480];
                for i in 0..480 {
                    x_active[3 * 480 + i] =
                        (2.0 * std::f64::consts::PI * 60.0 * (block * 480 + i) as f64 / 48_000.0)
                            .sin() as f32;
                }
                let mut x_bypass = x_active.clone();
                let y_active = active.process(&mut x_active);
                let y_bypass = bypass.process(&mut x_bypass);
                if block >= 100 {
                    out_active.extend_from_slice(&y_active[..480]);
                    out_bypass.extend_from_slice(&y_bypass[..480]);
                }
            }
            let thd = thd_percent(&out_active, 60.0);
            let gain_err_db = (20.0
                * (dft_component(&out_active, 60.0) / dft_component(&out_bypass, 60.0)).log10())
            .abs();
            assert!(
                thd < 0.001,
                "Stage::process 0 dBFS 60 Hz LFE THD {thd:.6}% >= 0.001%"
            );
            assert!(
                gain_err_db < 0.01,
                "Stage::process 0 dBFS 60 Hz LFE gain error {gain_err_db:.4} dB >= 0.01 dB"
            );
        }

        // 0 dBFS 1 kHz FL tone (amount = 0.25, highpass = 0.0 and highpass = 130.0)
        for highpass in [0.0, 130.0] {
            let mut active = Stage::new(path_str, 480, true, 0.25, highpass).unwrap();
            let mut bypass = Stage::new(path_str, 480, true, 0.0, highpass).unwrap();
            let mut out_active = Vec::new();
            let mut out_bypass = Vec::new();
            for block in 0..200 {
                let mut x_active = vec![0.0_f32; 12 * 480];
                for (i, sample) in x_active.iter_mut().enumerate().take(480) {
                    *sample = (2.0 * std::f64::consts::PI * 1000.0 * (block * 480 + i) as f64
                        / 48_000.0)
                        .sin() as f32;
                }
                let mut x_bypass = x_active.clone();
                let y_active = active.process(&mut x_active);
                let y_bypass = bypass.process(&mut x_bypass);
                if block >= 100 {
                    out_active.extend_from_slice(&y_active[..480]);
                    out_bypass.extend_from_slice(&y_bypass[..480]);
                }
            }
            let thd = thd_percent(&out_active, 1000.0);
            let gain_err_db = (20.0
                * (dft_component(&out_active, 1000.0) / dft_component(&out_bypass, 1000.0))
                    .log10())
            .abs();
            assert!(
                thd < 0.05,
                "Stage::process 0 dBFS 1 kHz FL (highpass={highpass}) THD {thd:.6}% >= 0.05%"
            );
            assert!(
                gain_err_db < 0.01,
                "Stage::process 0 dBFS 1 kHz FL (highpass={highpass}) gain error {gain_err_db:.4} dB >= 0.01 dB"
            );
        }

        // -20 dBFS FL midrange tones (300, 400, 500, 750, 1000 Hz)
        for freq in [300.0, 400.0, 500.0, 750.0, 1000.0] {
            let mut active = Stage::new(path_str, 480, true, 0.25, 0.0).unwrap();
            let mut out_active = Vec::new();
            for block in 0..200 {
                let mut x_active = vec![0.0_f32; 12 * 480];
                for (i, sample) in x_active.iter_mut().enumerate().take(480) {
                    *sample = (0.1
                        * (2.0 * std::f64::consts::PI * freq * (block * 480 + i) as f64 / 48_000.0)
                            .sin()) as f32;
                }
                let y_active = active.process(&mut x_active);
                if block >= 100 {
                    out_active.extend_from_slice(&y_active[..480]);
                }
            }
            let thd = thd_percent(&out_active, freq);
            assert!(
                thd < 0.1,
                "Stage::process -20 dBFS {freq} Hz FL THD {thd:.5}% >= 0.1%"
            );
        }

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn stage_reset_clears_state_to_match_fresh_stage_with_and_without_virtual_bass() {
        let taps = 1024;
        let peak_tap = 600;
        let n = 480;
        let path = write_channel_routing_filter(taps, peak_tap);
        let path_str = path.to_str().unwrap();

        for (bass, amount, highpass) in [(false, 0.0, 0.0), (true, 0.35, 130.0)] {
            let mut stage = Stage::new(path_str, n, bass, amount, highpass).unwrap();
            let mut fresh = Stage::new(path_str, n, bass, amount, highpass).unwrap();

            // Drive loud multi-channel audio (FL, FR, Center, LFE) to populate FIR history,
            // VirtualBass biquads, 80 ms decay envelopes, and 175-frame dry delay buffers.
            for block in 0..8 {
                let mut loud = vec![0.0_f32; 12 * n];
                for i in 0..n {
                    let t = (block * n + i) as f64 / 48_000.0;
                    loud[i] = (0.8 * (2.0 * std::f64::consts::PI * 220.0 * t).sin()) as f32;
                    loud[n + i] = (0.7 * (2.0 * std::f64::consts::PI * 330.0 * t).cos()) as f32;
                    loud[2 * n + i] = (0.6 * (2.0 * std::f64::consts::PI * 90.0 * t).sin()) as f32;
                    loud[3 * n + i] = (0.9 * (2.0 * std::f64::consts::PI * 55.0 * t).sin()) as f32;
                }
                let _ = stage.process(&mut loud);
            }

            stage.reset();

            // Silent blocks after reset must produce bit-exact silence.
            for _ in 0..4 {
                let mut silence = vec![0.0_f32; 12 * n];
                let out = stage.process(&mut silence);
                assert!(
                    out.iter().all(|&s| s == 0.0),
                    "non-zero tail leaked after Stage::reset (bass={bass})"
                );
            }

            // Subsequent audio after reset must match a fresh Stage bit-for-bit.
            for block in 0..6 {
                let mut a = vec![0.0_f32; 12 * n];
                for i in 0..n {
                    let t = (block * n + i) as f64 / 48_000.0;
                    a[i] = (0.4 * (2.0 * std::f64::consts::PI * 440.0 * t).sin()) as f32;
                    a[n + i] = (0.3 * (2.0 * std::f64::consts::PI * 550.0 * t).sin()) as f32;
                    a[2 * n + i] = (0.35 * (2.0 * std::f64::consts::PI * 110.0 * t).sin()) as f32;
                    a[3 * n + i] = (0.5 * (2.0 * std::f64::consts::PI * 60.0 * t).sin()) as f32;
                }
                let mut b = a.clone();
                let out_reset = stage.process(&mut a);
                let out_fresh = fresh.process(&mut b);
                assert_eq!(
                    out_reset.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    out_fresh.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    "reset Stage diverged from fresh Stage on block {block} (bass={bass})"
                );
            }
        }

        let _ = std::fs::remove_file(path);
    }

    fn write_pseudo_random_filter(taps: usize) -> (std::path::PathBuf, Vec<Vec<f32>>) {
        let path = std::env::temp_dir().join(format!(
            "nsp_lsac_equiv_{}_{}.nbf",
            std::process::id(),
            taps
        ));
        let mut bytes = Vec::with_capacity(24 + 24 * taps * 4);
        bytes.extend_from_slice(b"NSPNBF01");
        bytes.extend_from_slice(&48000u32.to_le_bytes());
        bytes.extend_from_slice(&12u32.to_le_bytes());
        bytes.extend_from_slice(&(taps as u32).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        let mut irs = Vec::with_capacity(24);
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15 ^ (taps as u64);
        for _k in 0..24 {
            let mut ir = Vec::with_capacity(taps);
            for t in 0..taps {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let r = ((state >> 33) as f32 / (u32::MAX >> 1) as f32) * 2.0 - 1.0;
                let decay = (-(t as f32) / (taps as f32 * 0.25)).exp();
                let sample = r * decay * 0.01;
                ir.push(sample);
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
            irs.push(ir);
        }
        std::fs::write(&path, bytes).unwrap();
        (path, irs)
    }

    struct ReferenceComplexFilters {
        fft: Arc<dyn Fft<f32>>,
        ifft: Arc<dyn Fft<f32>>,
        h: Vec<Vec<C>>,
        history: Vec<Vec<f32>>,
        x: Vec<Vec<C>>,
        sum: Vec<C>,
        scratch: Vec<C>,
        output: Vec<f32>,
        n: usize,
        size: usize,
        taps: usize,
    }

    impl ReferenceComplexFilters {
        fn new(irs: &[Vec<f32>], n: usize, taps: usize) -> Self {
            let size = (n + taps - 1).next_power_of_two();
            let mut planner = FftPlanner::new();
            let fft = planner.plan_fft_forward(size);
            let ifft = planner.plan_fft_inverse(size);
            let mut h = Vec::with_capacity(24);
            for ir in irs {
                let mut v = vec![C::default(); size];
                for (dst, &sample) in v.iter_mut().zip(ir) {
                    dst.re = sample;
                }
                fft.process(&mut v);
                h.push(v);
            }
            let scratch_len = fft
                .get_inplace_scratch_len()
                .max(ifft.get_inplace_scratch_len());
            Self {
                fft,
                ifft,
                h,
                history: vec![vec![0.0; taps - 1]; 12],
                x: vec![vec![C::default(); size]; 12],
                sum: vec![C::default(); size],
                scratch: vec![C::default(); scratch_len],
                output: vec![0.0; 2 * n],
                n,
                size,
                taps,
            }
        }

        fn process(&mut self, input: &[f32]) -> &[f32] {
            let keep = self.taps - 1;
            for c in 0..12 {
                let v = &mut self.x[c];
                v.fill(C::default());
                for (dst, &src) in v[..keep].iter_mut().zip(&self.history[c]) {
                    dst.re = src;
                }
                for t in 0..self.n {
                    v[keep + t].re = input[c * self.n + t];
                }
                if self.n >= keep {
                    self.history[c]
                        .copy_from_slice(&input[c * self.n + self.n - keep..(c + 1) * self.n]);
                } else {
                    self.history[c].copy_within(self.n.., 0);
                    self.history[c][keep - self.n..]
                        .copy_from_slice(&input[c * self.n..(c + 1) * self.n]);
                }
                self.fft.process_with_scratch(v, &mut self.scratch);
            }
            for ear in 0..2 {
                self.sum.fill(C::default());
                for c in 0..12 {
                    for k in 0..self.size {
                        self.sum[k] += self.x[c][k] * self.h[ear * 12 + c][k];
                    }
                }
                self.ifft
                    .process_with_scratch(&mut self.sum, &mut self.scratch);
                for t in 0..self.n {
                    self.output[ear * self.n + t] = self.sum[keep + t].re / self.size as f32;
                }
            }
            &self.output
        }
    }

    #[test]
    fn filters_dual_packed_matches_reference_complex_convolution() {
        let cases = [
            // (taps, n) covering 32..=4096 taps and both n >= keep and n < keep
            (32, 480),
            (32, 16),
            (64, 96),
            (64, 16),
            (256, 480),
            (256, 64),
            (1024, 480),
            (2048, 480),
            (4096, 480),
        ];

        let mut max_overall_diff = 0.0f32;
        for (taps, n) in cases {
            let (path, irs) = write_pseudo_random_filter(taps);
            let mut fast = Filters::load(path.to_str().unwrap(), n).unwrap();
            let mut reference = ReferenceComplexFilters::new(&irs, n, taps);

            let expected_half = fast.size / 2 + 1;
            assert_eq!(
                fast.h.len(),
                12 * expected_half,
                "expected contiguous half-spectrum storage for taps={taps}, n={n}"
            );

            let mut state: u64 = 0x517c_c1b7_2722_0a95 ^ ((taps as u64) << 16) ^ (n as u64);
            let mut input = vec![0.0f32; 12 * n];
            let mut case_max_diff = 0.0f32;

            for block in 0..4 {
                for sample in &mut input {
                    state = state
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    *sample = ((state >> 33) as f32 / (u32::MAX >> 1) as f32) * 2.0 - 1.0;
                }
                let got = fast.process(&input);
                let want = reference.process(&input);
                for (i, (&g, &w)) in got.iter().zip(want).enumerate() {
                    let diff = (g - w).abs();
                    if diff > case_max_diff {
                        case_max_diff = diff;
                    }
                    assert!(
                        diff <= 1e-6,
                        "mismatch at taps={taps}, n={n}, block={block}, idx={i}: got={g}, want={w}, diff={diff}"
                    );
                }
            }

            if case_max_diff > max_overall_diff {
                max_overall_diff = case_max_diff;
            }
            let _ = std::fs::remove_file(path);
        }
        assert!(max_overall_diff <= 1e-6);
    }
}
