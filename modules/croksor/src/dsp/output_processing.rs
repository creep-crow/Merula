// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
//! Shared in-place output DSP, owned and executed by the Rust pool writer.
//! Port of the validated N06 algorithm; no device timing or SRC here.
pub const MAX_EQ_BANDS: usize = 16;
pub const MAX_EQ_STAGES_PER_CHANNEL: usize = MAX_EQ_BANDS * 2;
pub const MAX_EQ_TAIL_FRAMES: u32 = 96_000;
pub const CONFIG_ABI_VERSION: u32 = 3;
pub const TEST_SIGNAL_ABI_VERSION: u32 = 1;
pub const TEST_SIGNAL_WAVEFORM_PINK: u32 = 0;
pub const TEST_SIGNAL_WAVEFORM_WHITE: u32 = 1;
pub const TEST_SIGNAL_WAVEFORM_SINE: u32 = 2;
pub const TEST_SIGNAL_MIN_FREQ_HZ: f64 = 20.0;
pub const TEST_SIGNAL_MAX_FREQ_HZ: f64 = 20_000.0;
pub const TEST_SIGNAL_MIN_LEVEL_DBFS: f64 = -60.0;
pub const TEST_SIGNAL_MAX_LEVEL_DBFS: f64 = -6.0;
pub const TEST_SIGNAL_DEFAULT_LEVEL_DBFS: f64 = -20.0;
pub const TEST_SIGNAL_RAMP_MS: f64 = 20.0;

pub const EQ_FILTER_PK: u32 = 0;
pub const EQ_FILTER_LS: u32 = 1;
pub const EQ_FILTER_HS: u32 = 2;
pub const EQ_FILTER_LP: u32 = 3;
pub const EQ_FILTER_HP: u32 = 4;
pub const EQ_FILTER_NO: u32 = 5;
pub const EQ_FILTER_AP: u32 = 6;

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct EqBand {
    pub enabled: u32,
    pub filter_type: u32,
    pub frequency_hz: f64,
    pub gain_db: f64,
    pub q: f64,
}

impl Default for EqBand {
    fn default() -> Self {
        Self {
            enabled: 0,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 0.0,
            gain_db: 0.0,
            q: 0.0,
        }
    }
}

fn eq_band_pole_tail_frames(frequency_hz: f64, gain_db: f64, q: f64, sample_rate: u32) -> u32 {
    let sr = sample_rate as f64;
    let f_eff = frequency_hz.min(sr * 0.5 - frequency_hz).max(1.0);
    let q_eff = q.max(0.5 / q) * (1.0 + gain_db.abs() / 8.0);
    let raw = ((14.0 * q_eff * sr) / (std::f64::consts::PI * f_eff)).ceil();
    raw.clamp(16.0, MAX_EQ_TAIL_FRAMES as f64) as u32
}

impl EqBand {
    pub fn validate(&self) -> Result<(), String> {
        if self.enabled > 1
            || self.filter_type > EQ_FILTER_AP
            || !self.frequency_hz.is_finite()
            || !(10.0..=23900.0).contains(&self.frequency_hz)
            || !self.gain_db.is_finite()
            || !(-24.0..=24.0).contains(&self.gain_db)
            || !self.q.is_finite()
            || !(0.1..=30.0).contains(&self.q)
        {
            return Err("Invalid EQ band config".into());
        }
        Ok(())
    }

    pub fn tail_frames(&self, sample_rate: u32) -> u32 {
        if self.enabled == 0 {
            return 0;
        }
        if self.filter_type <= EQ_FILTER_HS && self.gain_db == 0.0 {
            return 0;
        }
        eq_band_pole_tail_frames(self.frequency_hz, self.gain_db, self.q, sample_rate)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Config {
    pub size: u32,
    pub version: u32,
    pub channels: u32,
    pub sample_rate: u32,
    pub bypass: u32,
    pub limiter: u32,
    pub lookahead_frames: u32,
    pub reserved: u32,
    pub master: f64,
    pub ceiling: f64,
    pub release_ms: f64,
    pub trim: [f64; 32],
    pub delay_frames: [u32; 32],
    pub eq_enabled: u32,
    pub eq_global_count: u32,
    pub eq_preamp_db: f64,
    pub eq_global_bands: [EqBand; MAX_EQ_BANDS],
    pub eq_channel_counts: [u32; 32],
    pub eq_channel_bands: [[EqBand; MAX_EQ_BANDS]; 32],
    pub mute_mask: u32,
    pub invert_mask: u32,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use nsp_lsac_adapter::loudness::{Level, Loudness};
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    };

    #[test]
    fn equal_loudness_follows_hardware_and_feeds_the_limiter() {
        let endpoint_db = Arc::new(AtomicU64::new(0.0_f64.to_bits()));
        let points = [
            Level {
                spl_db: 55.0,
                low_db: 4.0,
                high_db: 0.5,
            },
            Level {
                spl_db: 75.0,
                low_db: 0.0,
                high_db: 0.0,
            },
        ];
        let cfg = Config {
            channels: 2,
            limiter: 1,
            ceiling: 0.8,
            lookahead_frames: 240,
            ..Config::default()
        };
        let mut processor = Processor::new(cfg).unwrap();
        let mut loudness = Loudness::new(endpoint_db.clone(), 75.0, &points).unwrap();
        let mut plain = Processor::new(cfg).unwrap();
        let tone = |amplitude: f64| -> Vec<f32> {
            (0..48000)
                .flat_map(|i| {
                    let v = (amplitude * (std::f64::consts::TAU * 315.0 * i as f64 / 48000.0).sin())
                        as f32;
                    [v, v]
                })
                .collect()
        };
        let peak = |samples: &[f32]| samples.iter().fold(0.0_f32, |p, v| p.max(v.abs()));
        let mut full = tone(0.1);
        let mut baseline = full.clone();
        loudness.process(&mut full);
        processor.process(&mut full).unwrap();
        plain.process(&mut baseline).unwrap();
        assert_eq!(full, baseline);
        endpoint_db.store((-10.0_f64).to_bits(), Relaxed);
        let mut low = tone(0.1);
        loudness.process(&mut low);
        processor.process(&mut low).unwrap();
        let db = 20.0 * f64::from(peak(&low[48000..]) / peak(&baseline[48000..])).log10();
        assert!((db - 2.0).abs() < 0.03, "{db}");
        assert!(low.chunks_exact(2).all(|frame| frame[0] == frame[1]));
        let mut hot = tone(0.72);
        loudness.process(&mut hot);
        processor.process(&mut hot).unwrap();
        assert!((peak(&hot) - 0.8).abs() < 0.001);
        endpoint_db.store(f64::NAN.to_bits(), Relaxed);
        let mut unavailable = tone(0.1);
        loudness.process(&mut unavailable);
        processor.process(&mut unavailable).unwrap();
        assert!((peak(&unavailable[80_000..]) - 0.1).abs() < 0.001);
    }
    #[test]
    fn invalid_block_does_not_mutate_pcm_or_state() {
        let mut p = Processor::new(Config {
            channels: 2,
            master: 0.5,
            ..Config::default()
        })
        .unwrap();
        let mut bad = [1., f32::NAN];
        let bits = bad.map(f32::to_bits);
        assert!(p.process(&mut bad).is_err());
        assert_eq!(bad.map(f32::to_bits), bits);
        assert_eq!(p.frame, 0);
        assert!(!p.has_input);
    }
    #[test]
    fn bypass_preserves_bits_and_has_no_history_or_tail() {
        let mut c = Config {
            channels: 2,
            bypass: 1,
            limiter: 1,
            lookahead_frames: 4800,
            ..Config::default()
        };
        c.delay_frames[0] = 48000;
        let mut p = Processor::new(c).unwrap();
        let mut pcm = [-0., f32::from_bits(0x7fc00001), 2., -2.];
        let bits = pcm.map(f32::to_bits);
        p.process(&mut pcm).unwrap();
        assert_eq!(pcm.map(f32::to_bits), bits);
        assert!(p.delay.is_empty() && p.pending.is_empty() && p.peaks.is_empty());
        p.finish();
        assert_eq!(p.drain(&mut [0.; 4]).unwrap(), 0);
        assert!(p.process(&mut pcm).is_err());
    }
    #[test]
    fn configuration_rejected_before_large_allocations() {
        assert_eq!(std::mem::size_of::<Config>(), 17488);
        assert!(
            Processor::new(Config {
                version: 2,
                ..Config::default()
            })
            .is_err()
        );
        assert!(
            Processor::new(Config {
                version: 4,
                ..Config::default()
            })
            .is_err()
        );
        assert!(
            Processor::new(Config {
                channels: 33,
                ..Config::default()
            })
            .is_err()
        );
        assert!(
            Processor::new(Config {
                lookahead_frames: 4801,
                ..Config::default()
            })
            .is_err()
        );
        let mut c = Config::default();
        c.delay_frames[0] = 48001;
        assert!(Processor::new(c).is_err());
    }
    #[test]
    fn lookahead_limits_transients_preserves_stereo_and_drains_exact_tail() {
        let config = Config {
            channels: 2,
            master: 4.,
            limiter: 1,
            ceiling: 0.8,
            lookahead_frames: 240,
            ..Config::default()
        };
        let mut p = Processor::new(config).unwrap();
        let mut pcm = vec![0.; 2000 * 2];
        for i in 0..2000 {
            let x = if i == 600 { 8. } else { 0.1 };
            pcm[2 * i] = x;
            pcm[2 * i + 1] = x * 0.25;
        }
        p.process(&mut pcm).unwrap();
        assert!(pcm[..480].iter().all(|x| *x == 0.));
        assert!(pcm.iter().all(|x| x.is_finite() && x.abs() <= 0.800001));
        for frame in pcm.chunks_exact(2) {
            assert!((frame[1] - frame[0] * 0.25).abs() < 1e-7);
        }
        // Gain begins declining before the delayed transient reaches the output.
        assert!(pcm[2 * 800] < pcm[2 * 600]);
        p.finish();
        let mut tail = vec![0.; 960];
        assert_eq!(p.drain(&mut tail).unwrap(), 240);
        assert_eq!(p.drain(&mut tail).unwrap(), 0);
    }
    #[test]
    fn lookahead_is_independent_of_process_block_boundaries() {
        let config = Config {
            channels: 2,
            master: 3.,
            limiter: 1,
            ceiling: 0.8,
            lookahead_frames: 240,
            ..Config::default()
        };
        let source: Vec<f32> = (0..12000)
            .map(|i| ((i as f32 * 0.17).sin()) * if i % 997 == 0 { 4. } else { 0.3 })
            .collect();
        let mut a = source.clone();
        let mut b = source;
        let mut p = Processor::new(config).unwrap();
        let mut q = Processor::new(config).unwrap();
        p.process(&mut a).unwrap();
        for chunk in b.chunks_mut(74) {
            q.process(chunk).unwrap();
        }
        assert_eq!(a, b);
    }
    pub(crate) static GAIN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn live_gain_and_telemetry_report_actual_pre_limiter_signal() {
        let _guard = GAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::limiter_control::set_gain(6.);
        let mut p = Processor::new(Config {
            channels: 2,
            limiter: 1,
            ceiling: 0.8,
            lookahead_frames: 240,
            ..Config::default()
        })
        .unwrap();
        let meter = crate::limiter_control::register(1., 0.8, 240);
        p.meter = Some(meter.clone());
        let mut pcm = vec![0.5; 48000 * 2];
        p.process(&mut pcm).unwrap();
        use std::sync::atomic::Ordering::Relaxed;
        let v = |a: &std::sync::atomic::AtomicU64| f64::from_bits(a.load(Relaxed));
        assert!((v(&meter.gain) - 6.).abs() < 1e-9);
        assert!((v(&meter.pre) - 0.5 * 10f64.powf(6. / 20.)).abs() < 1e-6);
        assert!(v(&meter.post) <= 0.800001);
        assert!(v(&meter.reduction) > 1.8);
        assert!(v(&meter.percent) > 99.);
        crate::limiter_control::set_gain(0.);
        let mut low = vec![0.01; 48000 * 2];
        p.process(&mut low).unwrap();
        assert!(p.boost_db.abs() < 1e-9);
        assert!(v(&meter.reduction) < 0.1);
    }

    #[test]
    fn cached_boost_gain_matches_direct_powf_when_steady_and_ramping() {
        let _guard = GAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let cfg = Config {
            channels: 2,
            master: 0.9,
            limiter: 0,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let meter = crate::limiter_control::register(cfg.master, cfg.ceiling, 0);
        p.meter = Some(meter);

        // Steady 0 dB, ramp up to +6 dB, hold steady at +6 dB, ramp down to -3 dB, hold steady.
        let stages = [
            (0.0_f64, 16usize),
            (6.0, 1500),
            (6.0, 32),
            (-3.0, 2000),
            (-3.0, 32),
        ];
        let mut ref_boost_db = 0.0_f64;
        for (target, frames) in stages {
            crate::limiter_control::set_gain(target);
            let mut pcm: Vec<f32> = (0..frames * 2)
                .map(|i| (((i as f32) * 0.13).sin()) * 0.25)
                .collect();
            let input = pcm.clone();
            p.process(&mut pcm).unwrap();
            for f in 0..frames {
                ref_boost_db += (target - ref_boost_db).clamp(-12. / 2400., 12. / 2400.);
                let ref_boost = 10f64.powf(ref_boost_db / 20.);
                for ch in 0..2 {
                    let gain = cfg.master * cfg.trim[ch] * ref_boost;
                    let expected = if gain == 1. {
                        input[f * 2 + ch]
                    } else {
                        (input[f * 2 + ch] as f64 * gain) as f32
                    };
                    assert_eq!(pcm[f * 2 + ch].to_bits(), expected.to_bits());
                }
            }
            assert_eq!(p.boost_db.to_bits(), ref_boost_db.to_bits());
            assert_eq!(
                p.boost_linear.to_bits(),
                10f64.powf(ref_boost_db / 20.).to_bits()
            );
        }
        crate::limiter_control::set_gain(0.);
    }

    #[test]
    fn multichannel_delay_ring_wraps_across_process_and_drain() {
        let mut cfg = Config {
            channels: 4,
            master: 1.0,
            limiter: 0,
            ..Config::default()
        };
        cfg.delay_frames[0] = 0;
        cfg.delay_frames[1] = 3;
        cfg.delay_frames[2] = 7;
        cfg.delay_frames[3] = 11;
        let mut p = Processor::new(cfg).unwrap();

        let total_frames = 53usize;
        let input: Vec<f32> = (0..total_frames)
            .flat_map(|f| (0..4).map(move |ch| (f * 10 + ch + 1) as f32))
            .collect();
        let mut out = Vec::new();
        for chunk in input.chunks(4 * 9) {
            let mut block = chunk.to_vec();
            p.process(&mut block).unwrap();
            out.extend_from_slice(&block);
        }
        p.finish();
        let mut drained = 0usize;
        let mut tail_buf = vec![0.0f32; 4 * 5];
        loop {
            let n = p.drain(&mut tail_buf).unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&tail_buf[..n * 4]);
            drained += n;
        }
        assert_eq!(drained, 11);
        assert_eq!(out.len(), (total_frames + 11) * 4);
        for f in 0..(total_frames + 11) {
            for ch in 0..4 {
                let delay = cfg.delay_frames[ch] as usize;
                let expected = if f >= delay && f - delay < total_frames {
                    input[(f - delay) * 4 + ch]
                } else {
                    0.0
                };
                assert_eq!(
                    out[f * 4 + ch].to_bits(),
                    expected.to_bits(),
                    "frame {f} ch {ch}"
                );
            }
        }
    }

    #[test]
    fn meter_window_flush_matches_per_frame_log10_and_avoids_negative_zero() {
        let _guard = GAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::limiter_control::set_gain(0.);
        let cfg = Config {
            channels: 2,
            master: 1.0,
            limiter: 1,
            ceiling: 0.5,
            lookahead_frames: 48,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let meter = crate::limiter_control::register(cfg.master, cfg.ceiling, cfg.lookahead_frames);
        p.meter = Some(meter.clone());
        use std::sync::atomic::Ordering::Relaxed;
        let load = |a: &std::sync::atomic::AtomicU64| f64::from_bits(a.load(Relaxed));

        // Window 1: completely below ceiling -> reduction must be +0.0 (not -0.0) and 0% limited.
        let mut quiet = vec![0.1_f32; 4800 * 2];
        p.process(&mut quiet).unwrap();
        assert_eq!(load(&meter.reduction).to_bits(), 0.0_f64.to_bits());
        assert_eq!(load(&meter.max_reduction).to_bits(), 0.0_f64.to_bits());
        assert_eq!(load(&meter.percent).to_bits(), 0.0_f64.to_bits());
        assert_eq!(meter.frames.load(Relaxed), 4800);

        // Window 2: loud signal exceeding ceiling -> non-zero reduction and limited percent.
        // The 0.1 -> 1.0 step discontinuity produces a genuine 4x intersample Gibbs overshoot
        // above 1.0 (~6.9 dB peak reduction vs 6.02 dB steady-state DC).
        let mut loud = vec![1.0_f32; 4800 * 2];
        p.process(&mut loud).unwrap();
        let win2_red = load(&meter.reduction);
        let win2_max = load(&meter.max_reduction);
        assert!(
            win2_red > 6.0 && win2_red < 7.2,
            "unexpected reduction: {win2_red}"
        );
        assert_eq!(win2_max.to_bits(), win2_red.to_bits());
        assert!(load(&meter.percent) > 95.0);
        assert_eq!(meter.frames.load(Relaxed), 9600);

        // Window 3: quiet again -> lookahead/release tail drains during this window.
        // The 1.0 -> 0.05 step (0.95) is slightly larger than Window 2's 0.1 -> 1.0 step (0.90),
        // so linear-phase 4x true-peak pre-ringing can slightly raise max_reduction here.
        let mut tail_quiet = vec![0.05_f32; 4800 * 2];
        p.process(&mut tail_quiet).unwrap();
        let win3_max = load(&meter.max_reduction);
        assert!(win3_max >= win2_max);
        assert_eq!(meter.frames.load(Relaxed), 14400);

        // Window 4: sustained quiet -> release has mostly recovered (e^-2 ~ 0.62 dB at start of window),
        // well below win2 peak, while max_reduction is preserved.
        let mut settled_quiet = vec![0.05_f32; 4800 * 2];
        p.process(&mut settled_quiet).unwrap();
        assert!(
            load(&meter.reduction) < 1.0 && load(&meter.reduction) < win2_red,
            "unexpected settled reduction: {}",
            load(&meter.reduction)
        );
        assert_eq!(load(&meter.max_reduction).to_bits(), win3_max.to_bits());
        assert_eq!(meter.frames.load(Relaxed), 19200);
    }

    #[test]
    fn live_gain_and_trim_updates_ramp_smoothly_without_clicks() {
        let cfg = Config {
            channels: 2,
            master: 1.0,
            limiter: 0,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        let mut warmup = vec![0.5_f32; 480 * 2];
        p.process(&mut warmup).unwrap();
        assert!(warmup.iter().all(|&s| (s - 0.5).abs() < 1e-6));

        let mut next = cfg;
        next.master = 0.25;
        next.trim[0] = 1.0;
        next.trim[1] = 0.5;
        live.publish(next).unwrap();

        let mut ramp = vec![0.5_f32; 4800 * 2];
        p.process(&mut ramp).unwrap();

        // Check max frame-to-frame step is smooth (no instantaneous click).
        let mut max_step_ch0 = 0.0_f32;
        let mut max_step_ch1 = 0.0_f32;
        for f in 1..4800 {
            max_step_ch0 = max_step_ch0.max((ramp[f * 2] - ramp[(f - 1) * 2]).abs());
            max_step_ch1 = max_step_ch1.max((ramp[f * 2 + 1] - ramp[(f - 1) * 2 + 1]).abs());
        }
        assert!(max_step_ch0 < 0.002, "ch0 click step: {max_step_ch0}");
        assert!(max_step_ch1 < 0.002, "ch1 click step: {max_step_ch1}");

        // Settled values at the end of 100 ms match target master * trim.
        assert!((ramp[4799 * 2] - 0.125).abs() < 1e-5, "{}", ramp[4799 * 2]);
        assert!(
            (ramp[4799 * 2 + 1] - 0.0625).abs() < 1e-5,
            "{}",
            ramp[4799 * 2 + 1]
        );
    }

    #[test]
    fn live_delay_and_limiter_transitions_are_valid_and_bounded() {
        let cfg = Config {
            channels: 2,
            master: 1.0,
            limiter: 0,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        let mut block = vec![0.4_f32; 480 * 2];
        p.process(&mut block).unwrap();

        // Enable per-channel delay and lookahead limiter live.
        let mut next = cfg;
        next.delay_frames[0] = 48;
        next.delay_frames[1] = 120;
        next.limiter = 1;
        next.ceiling = 0.3;
        next.release_ms = 25.0;
        next.lookahead_frames = 96;
        live.publish(next).unwrap();

        let mut active = vec![0.4_f32; 2400 * 2];
        p.process(&mut active).unwrap();
        assert!(active.iter().all(|s| s.is_finite()));
        // After crossfade settles, limiter enforces ceiling <= 0.3.
        assert!(
            active[1000 * 2..].iter().all(|s| s.abs() <= 0.3005),
            "limiter ceiling exceeded after live transition"
        );

        // Change delay and disable limiter live, then toggle bypass on and off.
        next.delay_frames[0] = 12;
        next.delay_frames[1] = 0;
        next.limiter = 0;
        next.lookahead_frames = 0;
        live.publish(next).unwrap();

        let mut after_limiter_off = vec![0.4_f32; 2400 * 2];
        p.process(&mut after_limiter_off).unwrap();
        assert!(after_limiter_off.iter().all(|s| s.is_finite()));
        assert!((after_limiter_off[2399 * 2] - 0.4).abs() < 1e-4);

        // Toggle bypass on live and verify smooth transition to dry signal.
        next.master = 0.2;
        next.bypass = 1;
        live.publish(next).unwrap();
        let mut bypassed = vec![0.4_f32; 1024 * 2];
        p.process(&mut bypassed).unwrap();
        assert!(bypassed.iter().all(|s| s.is_finite()));
        assert!((bypassed[1023 * 2] - 0.4).abs() < 1e-6);

        // Channel mismatch on live publish must be rejected.
        let mut bad = next;
        bad.channels = 4;
        assert!(live.publish(bad).is_err());
    }

    #[test]
    fn default_config_enables_limiter_for_multilane_peaks_and_preserves_unity_gain_below_ceiling() {
        let cfg = Config::default();
        assert_eq!(cfg.limiter, 1);
        assert!(cfg.ceiling > 0.0 && cfg.ceiling < 1.0);
        assert_eq!(cfg.lookahead_frames, 48);
        assert!(!cfg.neutral());

        let mut p = Processor::new(cfg).unwrap();
        // Single-lane nominal audio below ceiling passes at exact unity gain after lookahead delay.
        let lookahead = cfg.lookahead_frames as usize;
        let channels = cfg.channels as usize;
        let mut nominal = vec![0.5_f32; 480 * channels];
        p.process(&mut nominal).unwrap();
        assert!(
            nominal[..lookahead * channels].iter().all(|&s| s == 0.0),
            "expected zero-padded lookahead lead-in"
        );
        assert!(
            nominal[lookahead * channels..]
                .iter()
                .all(|&s| s == 0.5_f32),
            "expected unity gain below ceiling after lookahead delay"
        );

        // Multi-lane linearly summed peaks exceeding 0 dBFS stay within ceiling / [-1.0, 1.0].
        let mut multilane = vec![0.0_f32; 480 * channels];
        for lane in 0..4 {
            for sample in &mut multilane {
                *sample += 0.6_f32 + lane as f32 * 0.01;
            }
        }
        p.process(&mut multilane).unwrap();
        assert!(
            multilane.iter().all(|&s| s.is_finite()
                && s.abs() <= (cfg.ceiling as f32) + 1e-6
                && s.abs() <= 1.0)
        );
        let peak = multilane.iter().fold(0.0_f32, |acc, &v| acc.max(v.abs()));
        assert!(
            (peak - cfg.ceiling as f32).abs() < 1e-5,
            "expected peak near ceiling {}, got {peak}",
            cfg.ceiling
        );

        // Loudness-boosted peaks under default limiter config stay within [-1.0, 1.0].
        let endpoint_db = Arc::new(AtomicU64::new((-10.0_f64).to_bits()));
        let points = [
            Level {
                spl_db: 55.0,
                low_db: 4.0,
                high_db: 0.5,
            },
            Level {
                spl_db: 75.0,
                low_db: 0.0,
                high_db: 0.0,
            },
        ];
        let mut loudness = Loudness::new(endpoint_db, 75.0, &points).unwrap();
        let stereo_cfg = Config {
            channels: 2,
            ..Config::default()
        };
        let mut stereo_proc = Processor::new(stereo_cfg).unwrap();
        let mut boosted: Vec<f32> = (0..4800)
            .flat_map(|i| {
                let v = (0.9 * (std::f64::consts::TAU * 315.0 * i as f64 / 48000.0).sin()) as f32;
                [v, v]
            })
            .collect();
        loudness.process(&mut boosted);
        stereo_proc.process(&mut boosted).unwrap();
        assert!(boosted.iter().all(|&s| s.is_finite()
            && s.abs() <= (stereo_cfg.ceiling as f32) + 1e-6
            && s.abs() <= 1.0));
    }

    #[test]
    fn default_lookahead_controls_12khz_intersample_peaks_and_smooths_step_transients() {
        let _guard = GAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::limiter_control::set_gain(0.);

        let cfg = Config {
            channels: 2,
            ..Config::default()
        };
        assert_eq!(cfg.lookahead_frames, 48);
        let meter = crate::limiter_control::register(cfg.master, cfg.ceiling, cfg.lookahead_frames);
        let mut p = Processor::new(cfg).unwrap();
        p.meter = Some(meter);
        assert!(p.use_true_peak);
        assert_eq!(p.smooth_len, 43);
        assert!(crate::limiter_control::status().contains("\"detector\":\"linked-true-peak-4x\""));

        // 12 kHz 0.99 sample-peak cosine at 45 deg phase (intersample true peak = 0.99 * sqrt(2) = +2.92 dBTP).
        let frames = 2048usize;
        let mut cos12k = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let s = (0.99
                * std::f64::consts::SQRT_2
                * (std::f64::consts::FRAC_PI_2 * n as f64 + std::f64::consts::FRAC_PI_4).cos())
                as f32;
            cos12k.push(s);
            cos12k.push(s);
        }
        p.process(&mut cos12k).unwrap();
        let mut hist = [0.0_f64; TRUE_PEAK_TAPS_PER_PHASE];
        let mut onset_tp = 0.0_f64;
        let mut steady_tp = 0.0_f64;
        for f in 0..frames {
            let tp = true_peak_4x_sample(&mut hist, cos12k[f * 2] as f64);
            onset_tp = onset_tp.max(tp);
            if f >= 512 {
                steady_tp = steady_tp.max(tp);
            }
        }
        let onset_dbtp = 20.0 * onset_tp.log10();
        let steady_dbtp = 20.0 * steady_tp.log10();
        assert!(
            onset_dbtp <= -0.075,
            "default 12 kHz onset true peak exceeded -0.075 dBTP: {onset_dbtp:.4} dBTP"
        );
        assert!(
            steady_dbtp <= -0.085,
            "default 12 kHz steady-state true peak exceeded -0.085 dBTP: {steady_dbtp:.4} dBTP"
        );

        // 1 kHz step transient (0.5 -> 2.0): smooth gain steps <= 0.24 dB/sample and <= -0.09 dBTP peak.
        let mut step_proc = Processor::new(cfg).unwrap();
        let step_frame = 480usize;
        let total = 1440usize;
        let mut raw = Vec::with_capacity(total);
        let mut step_pcm = Vec::with_capacity(total * 2);
        for n in 0..total {
            let amp = if n < step_frame { 0.5 } else { 2.0 };
            let s = (amp * (std::f64::consts::TAU * 1000.0 * n as f64 / 48000.0).sin()) as f32;
            raw.push(s);
            step_pcm.push(s);
            step_pcm.push(s);
        }
        step_proc.process(&mut step_pcm).unwrap();
        let mut hist_step = [0.0_f64; TRUE_PEAK_TAPS_PER_PHASE];
        let mut step_tp = 0.0_f64;
        let mut prev_gain: Option<f64> = None;
        let mut max_step_db = 0.0_f64;
        let lookahead = cfg.lookahead_frames as usize;
        for f in 0..total {
            let out = step_pcm[f * 2] as f64;
            step_tp = step_tp.max(true_peak_4x_sample(&mut hist_step, out));
            if f >= lookahead {
                let inp = raw[f - lookahead] as f64;
                if inp.abs() > 0.05 {
                    let gain = (out / inp).abs();
                    if let Some(prev) = prev_gain
                        && gain > 0.0
                        && prev > 0.0
                    {
                        max_step_db = max_step_db.max((20.0 * (gain / prev).log10()).abs());
                    }
                    prev_gain = Some(gain);
                } else {
                    prev_gain = None;
                }
            }
        }
        let step_dbtp = 20.0 * step_tp.log10();
        assert!(
            step_dbtp <= -0.085,
            "1 kHz step transient true peak exceeded ceiling: {step_dbtp:.4} dBTP"
        );
        assert!(
            max_step_db <= 0.24,
            "1 kHz step transient gain step exceeded 0.24 dB/sample: {max_step_db:.4} dB"
        );

        // Explicit lookahead_frames: 0 preserves 0-frame delay and linked-sample-peak telemetry.
        let zero_cfg = Config {
            channels: 2,
            lookahead_frames: 0,
            ..Config::default()
        };
        let zero_meter = crate::limiter_control::register(
            zero_cfg.master,
            zero_cfg.ceiling,
            zero_cfg.lookahead_frames,
        );
        let mut zero_proc = Processor::new(zero_cfg).unwrap();
        zero_proc.meter = Some(zero_meter);
        assert!(!zero_proc.use_true_peak);
        assert_eq!(zero_proc.lookahead, 0);
        assert!(crate::limiter_control::status().contains("\"detector\":\"linked-sample-peak\""));
        let mut unity = vec![0.5_f32; 64 * 2];
        let expected_unity = unity.clone();
        zero_proc.process(&mut unity).unwrap();
        assert_eq!(unity, expected_unity);
        zero_proc.finish();
        assert_eq!(zero_proc.drain(&mut [0.0_f32; 16]).unwrap(), 0);
    }

    #[test]
    fn neutral_config_rejects_non_finite_samples_while_bypass_preserves_bits() {
        let neutral_cfg = Config {
            channels: 2,
            bypass: 0,
            limiter: 0,
            ..Config::default()
        };
        assert!(neutral_cfg.neutral());
        let mut neutral = Processor::new(neutral_cfg).unwrap();
        let mut bad = [f32::NAN, 0.5, f32::INFINITY, -0.5];
        let bad_bits = bad.map(f32::to_bits);
        assert_eq!(
            neutral.process(&mut bad),
            Err("Invalid output sample".into())
        );
        assert_eq!(bad.map(f32::to_bits), bad_bits);
        assert_eq!(neutral.frame, 0);
        assert!(!neutral.has_input);

        let mut neg_inf = [0.25, f32::NEG_INFINITY];
        assert_eq!(
            neutral.process(&mut neg_inf),
            Err("Invalid output sample".into())
        );

        let mut valid = [0.25_f32, -0.5, 0.75, -0.25];
        let valid_bits = valid.map(f32::to_bits);
        neutral.process(&mut valid).unwrap();
        assert_eq!(valid.map(f32::to_bits), valid_bits);
        assert_eq!(neutral.frame, 2);
        assert!(neutral.has_input);

        let mut bypass = Processor::new(Config {
            channels: 2,
            bypass: 1,
            limiter: 0,
            ..Config::default()
        })
        .unwrap();
        let mut raw = [f32::NAN, 0.5, f32::INFINITY, -0.5];
        let raw_bits = raw.map(f32::to_bits);
        bypass.process(&mut raw).unwrap();
        assert_eq!(raw.map(f32::to_bits), raw_bits);
    }

    #[test]
    fn finite_window_lookahead_eliminates_single_sample_gain_steps() {
        for lookahead in [48_u32, 96, 144] {
            let ceiling = 1.0;
            let cfg = Config {
                channels: 2,
                master: 1.0,
                limiter: 1,
                ceiling,
                lookahead_frames: lookahead,
                release_ms: 50.0,
                ..Config::default()
            };
            let mut p = Processor::new(cfg).unwrap();
            let total = 1024usize;
            let impulse_frame = 400usize;
            let probe = 0.1_f32;
            let impulse_amp = 10f64.powf(6.0 / 20.0) as f32; // +6 dBFS
            let mut pcm = vec![probe; total * 2];
            pcm[impulse_frame * 2] = impulse_amp;
            pcm[impulse_frame * 2 + 1] = impulse_amp;
            p.process(&mut pcm).unwrap();

            // Output never exceeds ceiling.
            assert!(
                pcm.iter().all(|x| x.is_finite() && x.abs() <= 1.000001),
                "lookahead={lookahead}: output exceeded ceiling"
            );

            // Reconstruct the applied gain around the attack ramp up to the impulse exit frame.
            let exit = impulse_frame + lookahead as usize;
            let mut prev_gain = 1.0_f64;
            let mut worst_step_db = 0.0_f64;
            for f in (impulse_frame + 1)..=exit {
                let input = if f == exit { impulse_amp } else { probe } as f64;
                let gain = (pcm[f * 2] as f64) / input;
                if gain > 0.0 && prev_gain > 0.0 {
                    let step_db = 20.0 * (gain / prev_gain).log10();
                    if step_db < worst_step_db {
                        worst_step_db = step_db;
                    }
                }
                prev_gain = gain;
            }
            // Finite-window linear ramp over W = (lookahead - 6) + 1 frames produces
            // smooth per-sample steps (~-0.20 dB at 48, ~-0.095 dB at 96, ~-0.062 dB at 144)
            // instead of the previous -2.72 dB / -1.10 dB / -0.42 dB single-sample clamp snaps.
            let l_eff = (lookahead - TRUE_PEAK_GROUP_DELAY) as f64;
            let expected_bound_db =
                20.0 * ((0.5_f64) / (0.5_f64 + 0.5_f64 / (l_eff + 1.0))).log10() - 0.05;
            assert!(
                worst_step_db >= expected_bound_db,
                "lookahead={lookahead}: worst single-sample gain step {worst_step_db:.4} dB exceeded smooth bound {expected_bound_db:.4} dB"
            );
        }
    }

    #[test]
    fn true_peak_4x_limits_intersample_12khz_sine_to_ceiling() {
        let ceiling = 1.0;
        let cfg = Config {
            channels: 2,
            master: 1.0,
            limiter: 1,
            ceiling,
            lookahead_frames: 96,
            release_ms: 50.0,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        // 12 kHz sine sampled at 45-degree phase at 48 kHz:
        // raw sample peak is 0.955 (< 1.0 ceiling), true peak is 0.955 * sqrt(2) = 1.3506 (+2.61 dBTP).
        let true_amp = 0.955_f64 * std::f64::consts::SQRT_2;
        let frames = 2048usize;
        let mut pcm = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let s = (true_amp
                * (std::f64::consts::FRAC_PI_2 * n as f64 + std::f64::consts::FRAC_PI_4).sin())
                as f32;
            pcm.push(s);
            pcm.push(s);
        }
        p.process(&mut pcm).unwrap();

        // Measure steady-state 4x true peak on the limited output.
        let mut hist = [0.0_f64; TRUE_PEAK_TAPS_PER_PHASE];
        let mut out_true_peak = 0.0_f64;
        let mut out_sample_peak = 0.0_f64;
        for f in 0..frames {
            let s = pcm[f * 2] as f64;
            let tp = true_peak_4x_sample(&mut hist, s);
            if f >= 512 {
                out_sample_peak = out_sample_peak.max(s.abs());
                out_true_peak = out_true_peak.max(tp);
            }
        }
        // Raw sample peak was 0.955, so true-peak limiting must attenuate it well below 0.955
        // and cap the 4x true peak at <= ceiling.
        assert!(
            out_sample_peak < 0.75,
            "12 kHz +2.61 dBTP sine was not attenuated: sample peak = {out_sample_peak}"
        );
        assert!(
            out_true_peak <= ceiling + 0.005,
            "4x true peak exceeded ceiling: {out_true_peak}"
        );
        assert!(
            out_true_peak >= ceiling - 0.02,
            "4x true peak over-attenuated: {out_true_peak}"
        );
    }

    /// Offline, independent 192 kHz reconstruction. Scatter each input sample
    /// into a zero-stuffed stream with the 48-tap Annex 2 prototype in time
    /// order, then also check a full 64-tap/phase Blackman sinc. Include both
    /// boundaries and the drain. Neither check calls the sidechain.
    pub(crate) fn reference_stereo_peak_4x(pcm: &[f32]) -> [f64; 2] {
        const HALF: [f64; 24] = [
            0.001708984375,
            -0.0291748046875,
            -0.0189208984375,
            -0.00830078125,
            0.010986328125,
            0.029296875,
            0.0330810546875,
            0.014892578125,
            -0.0196533203125,
            -0.0517578125,
            -0.0582275390625,
            -0.026611328125,
            0.033203125,
            0.089111328125,
            0.1015625,
            0.047607421875,
            -0.0594482421875,
            -0.16650390625,
            -0.2003173828125,
            -0.102294921875,
            0.1373291015625,
            0.465087890625,
            0.77978515625,
            0.97216796875,
        ];
        const R: usize = 32;
        let mut upsampled = vec![[0.0_f64; 2]; 2 * pcm.len() + 48];
        let mut padded = vec![[0.; 2]; pcm.len() / 2 + 4 * R];
        for (i, src) in pcm.chunks_exact(2).enumerate() {
            assert!(src.iter().all(|s| s.is_finite()));
            let stereo = [f64::from(src[0]), f64::from(src[1])];
            padded[2 * R + i] = stereo;
            for (k, &tap) in HALF.iter().chain(HALF.iter().rev()).enumerate() {
                for ear in 0..2 {
                    upsampled[i * 4 + k][ear] += stereo[ear] * tap;
                }
            }
        }
        let mut peak = [0.0_f64; 2];
        for frame in upsampled {
            for ear in 0..2 {
                peak[ear] = peak[ear].max(frame[ear].abs());
            }
        }
        for phase in 0..4 {
            let mut h: [f64; 2 * R] = std::array::from_fn(|i| {
                let x = std::f64::consts::PI * (i as f64 - (R - 1) as f64 - phase as f64 / 4.);
                let w = x / R as f64;
                let sinc = if x == 0. { 1. } else { x.sin() / x };
                sinc * (0.42 + 0.5 * w.cos() + 0.08 * (2. * w).cos())
            });
            let dc = h.iter().sum::<f64>();
            for tap in &mut h {
                *tap /= dc;
            }
            for window in padded.windows(h.len()) {
                let mut value = [0.; 2];
                for (&tap, frame) in h.iter().zip(window) {
                    value[0] += tap * frame[0];
                    value[1] += tap * frame[1];
                }
                for ear in 0..2 {
                    peak[ear] = peak[ear].max(value[ear].abs());
                }
            }
        }
        peak
    }

    #[test]
    fn binaural_true_peak_after_stereo_fir_and_drain_survives_block_splits() {
        let ceiling = 10.0_f64.powf(-1. / 20.);
        let cfg = Config {
            channels: 2,
            ceiling,
            ..Config::default()
        };
        assert_eq!((cfg.limiter, cfg.lookahead_frames), (1, 48));
        let mut raw = Vec::new();
        for i in 0..1963 {
            // The sample peaks remain below the ceiling even after +6 dB
            // headphone correction. Alternate the ear driving the limiter.
            let x = if i % 4 < 2 { 0.42 } else { -0.42 };
            raw.extend(if i < 960 {
                [x, -x * 0.5]
            } else {
                [-x * 0.5, x]
            });
        }
        let render = |cfg, block: usize| {
            let mut p = Processor::new_for_output(cfg, true).unwrap();
            let ir = [2.0_f32, 0., 0.];
            let bank =
                crate::convolution::ConvolverBank::from_impulses(&[Some(&ir), Some(&ir)], true, 0.)
                    .unwrap();
            p.set_convolution(Some(Box::new(bank))).unwrap();
            let mut pcm = raw.clone();
            for buf in pcm.chunks_mut(2 * block) {
                p.process(buf).unwrap();
            }
            p.finish();
            let mut tail = [0.; 34];
            loop {
                let n = p.drain(&mut tail).unwrap();
                if n == 0 {
                    break;
                }
                pcm.extend_from_slice(&tail[..2 * n]);
            }
            pcm
        };
        let unlimited = render(Config { limiter: 0, ..cfg }, 480);
        assert!(unlimited.iter().all(|v| v.abs() < ceiling as f32));
        assert!(
            reference_stereo_peak_4x(&unlimited)
                .iter()
                .all(|&v| v > 1.15)
        );
        let pcm = render(cfg, 127);
        assert_eq!(pcm, render(cfg, 480));
        assert_eq!(pcm.len(), raw.len() + 2 * (48 + 2));
        assert!(pcm[..96].iter().all(|&s| s == 0.));
        for peak in reference_stereo_peak_4x(&pcm) {
            let dbtp = 20. * peak.log10();
            assert!(
                (-1.5..=-1.).contains(&dbtp),
                "stereo FIR peak {dbtp:.6} dBTP"
            );
        }
        for (frame, input) in pcm[96..].chunks_exact(2).zip(raw.chunks_exact(2)) {
            assert!((frame[0] * input[1] - frame[1] * input[0]).abs() < 1e-6);
        }
    }

    #[test]
    fn binaural_true_peak_bounds_broadband_attacks_and_release_on_both_grids() {
        let ceiling = 10.0_f64.powf(-1. / 20.);
        for (lookahead_frames, release_ms) in [(46, 0.), (48, 50.), (96, 1.)] {
            let cfg = Config {
                channels: 2,
                ceiling,
                release_ms,
                lookahead_frames,
                ..Config::default()
            };
            let mut proc = Processor::new_for_output(cfg, true).unwrap();
            let mut rng = 0x1234_abcd_u32;
            let mut pcm = Vec::new();
            for n in 0..8192 {
                let level = if n % 127 < 61 { 0.1 } else { 2.5 };
                for _ in 0..2 {
                    rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    pcm.push((rng as i32 as f32 / i32::MAX as f32) * level);
                }
            }
            for samples in pcm.chunks_mut(2 * 113) {
                proc.process(samples).unwrap();
            }
            proc.finish();
            let mut tail = [0.; 192];
            let drained = proc.drain(&mut tail).unwrap();
            assert_eq!(drained, lookahead_frames as usize);
            pcm.extend_from_slice(&tail[..2 * drained]);
            for peak in reference_stereo_peak_4x(&pcm) {
                assert!(
                    peak > 0.75 && peak <= ceiling,
                    "lookahead {lookahead_frames}, peak {peak}"
                );
            }
        }
    }

    #[test]
    fn binaural_true_peak_protects_both_taps_when_lookahead_changes_mid_burst() {
        let ceiling = 10.0_f64.powf(-1. / 20.);
        for release_ms in [0., 1., 50.] {
            for (from, to) in [(480, 48), (480, 96), (480, 240), (48, 480)] {
                let cfg = Config {
                    channels: 2,
                    lookahead_frames: from,
                    release_ms,
                    ceiling,
                    ..Config::default()
                };
                let mut p = Processor::new_for_output(cfg, true).unwrap();
                let live = p.attach_live_control();
                let mut pcm = vec![0.; 3 * 480 * 2];
                // On a decrease only the outgoing tap can still see the burst.
                // On an increase, a fresh burst arrives during its fade-out.
                let start = if from > to { 0 } else { 480 };
                for i in start..start + 180 {
                    pcm[i * 2..i * 2 + 2].fill(if i % 4 < 2 { 0.84 } else { -0.84 });
                }
                p.process(&mut pcm[..960]).unwrap();
                live.publish(Config {
                    lookahead_frames: to,
                    ..cfg
                })
                .unwrap();
                for block in pcm[960..].chunks_mut(960) {
                    p.process(block).unwrap();
                }
                assert_eq!(p.lookahead_xfade_left, 0);
                assert!(pcm[960..1472].iter().any(|s| s.abs() > 0.3));
                for peak in reference_stereo_peak_4x(&pcm) {
                    assert!(
                        peak <= ceiling,
                        "{from} -> {to}, release {release_ms} ms, {:.6} dBTP",
                        20. * peak.log10()
                    );
                }
            }
        }
    }

    #[test]
    fn binaural_true_peak_guard_preserves_legacy_stereo_and_live_user_settings() {
        let cfg = Config {
            channels: 2,
            ..Config::default()
        };
        assert_eq!(cfg.ceiling, 0.99);
        let legacy = Processor::new(cfg).unwrap();
        assert!(legacy.binaural_guard.is_none());
        assert_eq!((legacy.lookahead, legacy.smooth_len), (48, 43));
        let mut p = Processor::new_for_output(cfg, true).unwrap();
        let live = p.attach_live_control();
        assert_eq!(p.config.ceiling, cfg.ceiling);
        for h in &p.binaural_guard.as_ref().unwrap().sinc {
            assert!(h.iter().map(|v| v.abs()).sum::<f64>() < 3.);
        }
        for h in &p.binaural_guard.as_ref().unwrap().annex {
            assert!(h.iter().map(|v| v.abs()).sum::<f64>() < 3.);
        }
        let mut nominal = vec![0.25; 960];
        p.process(&mut nominal).unwrap();
        assert!(nominal[96..].iter().all(|&s| s == 0.25));
        for ceiling in [0.93, 0.70] {
            live.publish(Config { ceiling, ..cfg }).unwrap();
            let mut pcm = vec![0.; 4800];
            for (i, frame) in pcm.chunks_exact_mut(2).enumerate() {
                frame.fill(if i % 4 < 2 { 0.875 } else { -0.875 });
            }
            p.process(&mut pcm).unwrap();
            assert_eq!(p.config.ceiling, ceiling);
            let steady = &pcm[1024..];
            let peak = f64::from(steady[0].abs()) * std::f64::consts::SQRT_2;
            assert!((0.95 * ceiling..=ceiling).contains(&peak), "peak={peak}");
        }
        let mut no_delay = Processor::new_for_output(
            Config {
                lookahead_frames: 0,
                ..cfg
            },
            true,
        )
        .unwrap();
        let mut dry = [0.5, -0.25];
        no_delay.process(&mut dry).unwrap();
        assert_eq!(dry, [0.5, -0.25]);
    }

    #[test]
    fn binaural_limiter_clamps_short_live_lookahead_to_guard_floor() {
        let cfg = Config {
            channels: 2,
            limiter: 1,
            bypass: 0,
            lookahead_frames: 0,
            ..Config::default()
        };
        let mut p = Processor::new_for_output(cfg, true).unwrap();
        assert_eq!(p.lookahead, 0);
        assert!(p.binaural_guard.is_some());
        let live = p.attach_live_control();
        live.publish(Config {
            lookahead_frames: 3,
            ..cfg
        })
        .unwrap();
        p.process(&mut vec![0.1_f32; 2 * 480]).unwrap();
        assert_eq!(p.lookahead, BINAURAL_MIN_LOOKAHEAD);
        assert!(p.use_true_peak);

        // Explicit bypass keeps the legacy zero-delay path intact.
        let bypass = Config {
            bypass: 1,
            lookahead_frames: 0,
            ..cfg
        };
        let dry = Processor::new_for_output(bypass, true).unwrap();
        assert_eq!(dry.lookahead, 0);
    }

    #[test]
    fn binaural_peak_guard_ring_buffer_and_gating_match_reference_gain_decisions() {
        fn ref_phase_bound<const N: usize>(x: &[f64], h: &[f64; N], m: usize) -> f64 {
            let mut prefix = [0.; N];
            let mut sum = 0.;
            let mut l1 = 0.;
            for i in 0..N {
                sum += x[i] * h[i];
                prefix[i] = sum;
                let start = if i < m { 0. } else { prefix[i - m] };
                l1 += (sum - start).abs();
            }
            l1 += m.saturating_sub(N) as f64 * sum.abs();
            for p in &prefix[N.saturating_sub(m)..N - 1] {
                l1 += (sum - p).abs();
            }
            0.5 * (sum.abs() + l1 / m as f64)
        }

        fn ref_bound(
            history: &[[f64; BINAURAL_TAPS]; 2],
            annex: &[[f64; 12]; 4],
            sinc: &[[f64; BINAURAL_TAPS]],
            smooth_len: usize,
        ) -> f64 {
            let mut bound = 0.0_f64;
            for x in history {
                let mut ear = x[0].abs();
                for taps in annex {
                    ear = ear.max(ref_phase_bound(x, taps, smooth_len));
                }
                for taps in sinc {
                    ear = ear.max(ref_phase_bound(x, taps, smooth_len));
                }
                // Compute the high-band contribution by repeated differences,
                // independently of the binomial FIR in the production guard.
                let mut diff = *x;
                for n in (BINAURAL_TAPS - 20..BINAURAL_TAPS).rev() {
                    for i in 0..n {
                        diff[i] = (diff[i] - diff[i + 1]) * 0.5;
                    }
                }
                let residue = diff[..BINAURAL_TAPS - 20]
                    .iter()
                    .step_by(3)
                    .map(|v| v * v)
                    .sum::<f64>();
                bound = bound.max(ear + (residue / 6.).sqrt());
            }
            bound * (1.0 + 4.0 * f64::from(f32::EPSILON))
        }

        let mut guard = BinauralPeakGuard::new();
        let annex = guard.annex;
        let sinc = guard.sinc;
        let ceilings = [10.0_f64.powf(-1. / 20.), 0.70];

        for smooth_len in [1, 6, 10, 12, 20, 38, 43, 64] {
            guard.reset_history();
            let mut ref_history = [[0.0_f64; BINAURAL_TAPS]; 2];
            let mut rng = 0x51a7_beef_u32;

            for n in 0..512_usize {
                if n == 256 {
                    guard.reset_history();
                    ref_history = [[0.0_f64; BINAURAL_TAPS]; 2];
                }
                let ceiling = ceilings[(n / 128) % ceilings.len()];
                let frame = match n % 96 {
                    // Pure silence and quiet passages (below L1 gate)
                    0..=15 => [0.0_f32, 0.0_f32],
                    16..=31 => [0.15_f32, -0.18_f32],
                    // Moderate levels straddling the L1 and abs_sum gates
                    32..=47 => {
                        let s = if n % 4 < 2 { 0.42_f32 } else { -0.42_f32 };
                        [s, -s * 0.85]
                    }
                    // Broadband transients exceeding ceiling
                    48..=71 => {
                        let mut pair = [0.0_f32; 2];
                        for slot in &mut pair {
                            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                            *slot = (rng as i32 as f32 / i32::MAX as f32) * 2.5;
                        }
                        pair
                    }
                    // High-frequency inter-sample peak pattern (12 kHz at 48 kHz)
                    _ => {
                        let s = if n % 4 < 2 { 0.84_f32 } else { -0.84_f32 };
                        [s, s * 0.5]
                    }
                };

                let opt_bound = guard.push(&frame, smooth_len, ceiling);
                for (x, &s) in ref_history.iter_mut().zip(&frame) {
                    x.copy_within(..BINAURAL_TAPS - 1, 1);
                    x[0] = f64::from(s);
                }
                let expected_bound = ref_bound(&ref_history, &annex, &sinc, smooth_len);

                let opt_gain = ceiling / opt_bound.max(ceiling);
                let ref_gain = ceiling / expected_bound.max(ceiling);
                assert!(
                    (opt_gain - ref_gain).abs() <= 1e-15,
                    "smooth_len={smooth_len}, n={n}, ceiling={ceiling}: \
                     opt_bound={opt_bound}, expected_bound={expected_bound}, \
                     opt_gain={opt_gain}, ref_gain={ref_gain}"
                );

                // Verify direct bound() with a lower ceiling (as in fade_envelope / live publish)
                let lower_ceiling = ceiling * 0.5;
                let opt_lower = guard.bound(smooth_len, lower_ceiling);
                let opt_lower_gain = lower_ceiling / opt_lower.max(lower_ceiling);
                let ref_lower_gain = lower_ceiling / expected_bound.max(lower_ceiling);
                assert!(
                    (opt_lower_gain - ref_lower_gain).abs() <= 1e-15,
                    "lower ceiling smooth_len={smooth_len}, n={n}: \
                     opt_lower={opt_lower}, expected_bound={expected_bound}"
                );
            }
        }
    }

    #[test]
    fn short_lookahead_falls_back_to_sample_peak_and_reports_detector_label() {
        let _guard = GAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::limiter_control::set_gain(0.);

        // Lookahead < 6 frames uses sample-peak fallback and keeps exact lookahead latency.
        for lookahead in [0_u32, 3] {
            let cfg = Config {
                channels: 2,
                master: 1.0,
                limiter: 1,
                ceiling: 0.8,
                lookahead_frames: lookahead,
                ..Config::default()
            };
            let mut p = Processor::new(cfg).unwrap();
            assert!(!p.use_true_peak);
            assert!(p.tp_history.is_empty());
            assert!(p.smooth_buf.is_empty());
            let mut pcm = vec![0.2_f32; 64 * 2];
            pcm[20 * 2] = 2.0;
            pcm[20 * 2 + 1] = 2.0;
            p.process(&mut pcm).unwrap();
            assert!(pcm.iter().all(|x| x.is_finite() && x.abs() <= 0.800001));
            p.finish();
            let mut tail = vec![0.0_f32; 32 * 2];
            assert_eq!(p.drain(&mut tail).unwrap(), lookahead as usize);

            let _meter = crate::limiter_control::register(1.0, 0.8, lookahead);
            assert!(
                crate::limiter_control::status().contains("\"detector\":\"linked-sample-peak\"")
            );
        }

        let _meter = crate::limiter_control::register(1.0, 0.8, TRUE_PEAK_GROUP_DELAY);
        assert!(crate::limiter_control::status().contains("\"detector\":\"linked-true-peak-4x\""));
    }

    #[test]
    fn live_lookahead_crossing_true_peak_threshold_updates_detector_smoothing_tail_and_status() {
        let _guard = GAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::limiter_control::set_gain(0.);

        let cfg = Config {
            channels: 2,
            master: 1.0,
            limiter: 1,
            ceiling: 0.8,
            lookahead_frames: 96,
            release_ms: 50.0,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let meter = crate::limiter_control::register(cfg.master, cfg.ceiling, cfg.lookahead_frames);
        p.meter = Some(meter);
        let live = p.attach_live_control();

        assert!(p.use_true_peak);
        assert_eq!(p.peak_window, 96 - TRUE_PEAK_GROUP_DELAY);
        assert_eq!(p.smooth_len, (96 - TRUE_PEAK_GROUP_DELAY) as usize + 1);
        assert!(crate::limiter_control::status().contains("\"detector\":\"linked-true-peak-4x\""));

        let make_12khz_sine = |frames: usize, start_frame: usize| -> Vec<f32> {
            // 12 kHz sine at 45 deg phase: raw peak = 0.764 (< 0.8 ceiling),
            // 4x true peak = 0.764 * sqrt(2) = 1.080 (+2.6 dB above 0.8 ceiling).
            let true_amp = 0.764_f64 * std::f64::consts::SQRT_2;
            let mut buf = Vec::with_capacity(frames * 2);
            for n in 0..frames {
                let idx = (start_frame + n) as f64;
                let s = (true_amp
                    * (std::f64::consts::FRAC_PI_2 * idx + std::f64::consts::FRAC_PI_4).sin())
                    as f32;
                buf.push(s);
                buf.push(s);
            }
            buf
        };

        let mut block = make_12khz_sine(512, 0);
        p.process(&mut block).unwrap();
        assert!(block.iter().all(|x| x.is_finite() && x.abs() <= 0.800001));

        // 1) Cross 6-frame threshold downward: 96 -> 3 (true-peak 4x -> sample-peak).
        let mut next = cfg;
        next.lookahead_frames = 3;
        live.publish(next).unwrap();
        let mut down_block = vec![0.9_f32; 512 * 2];
        p.process(&mut down_block).unwrap();
        assert!(!p.use_true_peak);
        assert_eq!(p.lookahead, 3);
        assert_eq!(p.peak_window, 3);
        assert_eq!(p.smooth_len, 0);
        assert_eq!(p.smooth_pos, 0);
        assert!(down_block.iter().all(|x| x.is_finite()));
        assert!(down_block[300 * 2..].iter().all(|x| x.abs() <= 0.800001));
        assert!(crate::limiter_control::status().contains("\"detector\":\"linked-sample-peak\""));

        // 2) Cross exact 6-frame threshold upward: 3 -> 6 (sample-peak -> true-peak 4x, smooth_len = 0).
        next.lookahead_frames = TRUE_PEAK_GROUP_DELAY;
        live.publish(next).unwrap();
        let mut eq6_block = make_12khz_sine(512, 1024);
        p.process(&mut eq6_block).unwrap();
        assert!(p.use_true_peak);
        assert_eq!(p.lookahead, TRUE_PEAK_GROUP_DELAY);
        assert_eq!(p.peak_window, 0);
        assert_eq!(p.smooth_len, 0);
        assert!(eq6_block.iter().all(|x| x.is_finite()));
        assert!(crate::limiter_control::status().contains("\"detector\":\"linked-true-peak-4x\""));

        // 3) Cross exact 6-frame threshold downward: 6 -> 5 (true-peak 4x -> sample-peak).
        next.lookahead_frames = TRUE_PEAK_GROUP_DELAY - 1;
        live.publish(next).unwrap();
        let mut eq5_block = vec![0.5_f32; 512 * 2];
        p.process(&mut eq5_block).unwrap();
        assert!(!p.use_true_peak);
        assert_eq!(p.lookahead, 5);
        assert_eq!(p.peak_window, 5);
        assert_eq!(p.smooth_len, 0);
        assert!(eq5_block.iter().all(|x| x.is_finite()));
        assert!(crate::limiter_control::status().contains("\"detector\":\"linked-sample-peak\""));

        // 4) Stress max lookahead boundary (4800) and back to 48 without out-of-bounds.
        next.lookahead_frames = LIVE_MAX_LOOKAHEAD_FRAMES as u32;
        live.publish(next).unwrap();
        let mut max_block = vec![0.3_f32; 128 * 2];
        p.process(&mut max_block).unwrap();
        assert!(p.use_true_peak);
        assert_eq!(
            p.peak_window,
            LIVE_MAX_LOOKAHEAD_FRAMES as u32 - TRUE_PEAK_GROUP_DELAY
        );
        assert_eq!(
            p.smooth_len,
            LIVE_MAX_LOOKAHEAD_FRAMES - TRUE_PEAK_GROUP_DELAY as usize + 1
        );
        assert!(p.smooth_pos < p.smooth_len);
        assert!(max_block.iter().all(|x| x.is_finite()));
        assert!(crate::limiter_control::status().contains("\"detector\":\"linked-true-peak-4x\""));

        // 5) Settle at 48 frames (above 6-frame threshold) and verify 4x true-peak limiting + tail length.
        next.lookahead_frames = 48;
        live.publish(next).unwrap();
        let mut up_block = make_12khz_sine(1536, 2048);
        p.process(&mut up_block).unwrap();
        assert!(p.use_true_peak);
        assert_eq!(p.lookahead, 48);
        assert_eq!(p.peak_window, 42);
        assert_eq!(p.smooth_len, 43);
        assert!(p.smooth_pos < p.smooth_len);
        assert!(up_block.iter().all(|x| x.is_finite()));
        assert!(crate::limiter_control::status().contains("\"detector\":\"linked-true-peak-4x\""));
        let mut hist = [0.0_f64; TRUE_PEAK_TAPS_PER_PHASE];
        let mut out_true_peak = 0.0_f64;
        for f in 0..1536 {
            let tp = true_peak_4x_sample(&mut hist, up_block[f * 2] as f64);
            if f >= 512 {
                out_true_peak = out_true_peak.max(tp);
            }
        }
        assert!(
            out_true_peak <= 0.8 + 0.005,
            "4x true peak exceeded ceiling after live switch: {out_true_peak}"
        );

        p.finish();
        let mut tail = vec![0.0_f32; 16 * 2];
        let mut drained = 0usize;
        loop {
            let n = p.drain(&mut tail).unwrap();
            if n == 0 {
                break;
            }
            assert!(tail[..n * 2].iter().all(|x| x.is_finite()));
            drained += n;
        }
        assert_eq!(drained, 48);
    }

    #[test]
    fn live_switch_down_below_threshold_drains_exact_delay_plus_lookahead_tail() {
        let _guard = GAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::limiter_control::set_gain(0.);

        let cfg = Config {
            channels: 2,
            master: 1.0,
            limiter: 1,
            ceiling: 0.8,
            lookahead_frames: 96,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let meter = crate::limiter_control::register(cfg.master, cfg.ceiling, cfg.lookahead_frames);
        p.meter = Some(meter);
        let live = p.attach_live_control();

        let mut warmup = vec![0.25_f32; 256 * 2];
        p.process(&mut warmup).unwrap();

        let mut next = cfg;
        next.delay_frames[0] = 10;
        next.delay_frames[1] = 4;
        next.lookahead_frames = 3;
        live.publish(next).unwrap();

        let mut active = vec![0.25_f32; 512 * 2];
        p.process(&mut active).unwrap();
        assert!(!p.use_true_peak);
        assert_eq!(p.max_delay, 10);
        assert_eq!(p.lookahead, 3);
        assert!(crate::limiter_control::status().contains("\"detector\":\"linked-sample-peak\""));

        p.finish();
        let mut tail = vec![0.0_f32; 8 * 2];
        let mut drained = 0usize;
        loop {
            let n = p.drain(&mut tail).unwrap();
            if n == 0 {
                break;
            }
            assert!(tail[..n * 2].iter().all(|x| x.is_finite()));
            drained += n;
        }
        assert_eq!(drained, 13);
    }

    #[test]
    fn live_bypass_exit_with_warm_rings_has_no_silence_or_clicks_for_delay_and_lookahead() {
        for (delay, lookahead) in [(480_u32, 0_u32), (0_u32, 480_u32)] {
            let mut cfg = Config {
                channels: 2,
                bypass: 1,
                master: 1.0,
                limiter: if lookahead > 0 { 1 } else { 0 },
                ceiling: 0.99,
                lookahead_frames: lookahead,
                ..Config::default()
            };
            cfg.delay_frames[0] = delay;
            cfg.delay_frames[1] = delay;

            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            // Warm both live rings while bypassed (bit-exact dry output).
            let mut bypass_block = vec![0.5_f32; 512 * 2];
            let expected_bypass = bypass_block.clone();
            p.process(&mut bypass_block).unwrap();
            assert_eq!(bypass_block, expected_bypass);
            assert_eq!(p.delay_valid_frames, 512);
            assert_eq!(p.pending_valid_frames, 512);
            assert_eq!(p.serial_pending_valid_frames, 512 - u64::from(delay));

            // Exit bypass live and verify continuous 0.5 output with zero silent frames or clicks.
            let mut active_cfg = cfg;
            active_cfg.bypass = 0;
            live.publish(active_cfg).unwrap();

            let mut after_exit = vec![0.5_f32; 1024 * 2];
            p.process(&mut after_exit).unwrap();
            assert!(
                after_exit.iter().all(|&s| (s - 0.5).abs() < 1e-5),
                "delay={delay}, lookahead={lookahead}: dropout or click after warm bypass exit (min={}, max={})",
                after_exit.iter().copied().fold(f32::INFINITY, f32::min),
                after_exit.iter().copied().fold(f32::NEG_INFINITY, f32::max),
            );
            assert_eq!(p.bypass_mix, 0.0);
            assert_eq!(p.lookahead_xfade_left, 0);
        }
    }

    #[test]
    fn live_bypass_exit_before_rings_primed_holds_dry_until_ready() {
        for (delay, lookahead) in [(480_u32, 0_u32), (0_u32, 480_u32)] {
            let mut cfg = Config {
                channels: 2,
                bypass: 1,
                master: 1.0,
                limiter: if lookahead > 0 { 1 } else { 0 },
                ceiling: 0.99,
                lookahead_frames: lookahead,
                ..Config::default()
            };
            cfg.delay_frames[0] = delay;
            cfg.delay_frames[1] = delay;

            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            // Run only 100 frames in bypass (< 480 required for priming).
            let mut short_bypass = vec![0.5_f32; 100 * 2];
            p.process(&mut short_bypass).unwrap();
            assert_eq!(p.delay_valid_frames, 100);
            assert_eq!(p.pending_valid_frames, 100);
            assert_eq!(
                p.serial_pending_valid_frames,
                100u64.saturating_sub(u64::from(delay))
            );

            // Exit bypass early: bypass_mix must stay held at 1.0 until primed, then crossfade cleanly.
            let mut active_cfg = cfg;
            active_cfg.bypass = 0;
            live.publish(active_cfg).unwrap();

            let mut unprimed_block = vec![0.5_f32; 380 * 2];
            p.process(&mut unprimed_block).unwrap();
            assert!(
                unprimed_block.iter().all(|&s| (s - 0.5).abs() < 1e-6),
                "delay={delay}, lookahead={lookahead}: dropout while waiting for priming"
            );
            assert_eq!(
                p.bypass_mix, 1.0,
                "delay={delay}, lookahead={lookahead}: bypass_mix started before rings were primed"
            );

            // Now rings have 480 valid frames: crossfade completes with zero dropouts.
            let mut primed_block = vec![0.5_f32; 512 * 2];
            p.process(&mut primed_block).unwrap();
            assert!(
                primed_block.iter().all(|&s| (s - 0.5).abs() < 1e-5),
                "delay={delay}, lookahead={lookahead}: dropout or click during deferred bypass exit"
            );
            assert_eq!(p.bypass_mix, 0.0);
        }
    }

    #[test]
    fn live_bypass_sanitizes_non_finite_samples_in_warm_rings_while_preserving_dry_bits() {
        let cfg = Config {
            channels: 2,
            bypass: 1,
            master: 1.0,
            limiter: 1,
            ceiling: 0.99,
            lookahead_frames: 4,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        let mut raw = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.0_f32];
        let raw_bits = raw.map(f32::to_bits);
        p.process(&mut raw).unwrap();
        assert_eq!(raw.map(f32::to_bits), raw_bits);
        assert_eq!(p.delay_valid_frames, 2);
        assert_eq!(p.pending_valid_frames, 2);

        // Exit bypass with finite audio: sanitized warm rings must never leak NaN/Inf.
        let mut active_cfg = cfg;
        active_cfg.bypass = 0;
        live.publish(active_cfg).unwrap();
        let mut finite_block = vec![0.25_f32; 512 * 2];
        p.process(&mut finite_block).unwrap();
        assert!(finite_block.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn live_lookahead_increase_at_100_valid_frames_defers_crossfade_without_silence_or_clicks() {
        let cfg = Config {
            channels: 2,
            master: 1.0,
            limiter: 1,
            ceiling: 0.99,
            lookahead_frames: 0,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        // Populate 100 valid frames with lookahead = 0.
        let mut warmup = vec![0.5_f32; 100 * 2];
        p.process(&mut warmup).unwrap();
        assert_eq!(p.pending_valid_frames, 100);
        assert!(warmup.iter().all(|&s| (s - 0.5).abs() < 1e-6));

        // Increase lookahead live from 0 to 480 while only 100 frames are valid.
        let mut next = cfg;
        next.lookahead_frames = 480;
        live.publish(next).unwrap();

        // Next 380 frames must hold the previous tap (0.5) and defer lookahead_xfade_left.
        let mut priming = vec![0.5_f32; 380 * 2];
        p.process(&mut priming).unwrap();
        assert!(
            priming.iter().all(|&s| (s - 0.5).abs() < 1e-5),
            "silent dropout or click while priming new lookahead tap"
        );
        assert_eq!(p.pending_valid_frames, 480);
        assert_eq!(p.lookahead_xfade_left, XFADE_FRAMES);

        // Once primed, the 256-frame crossfade runs and finishes smoothly with no clicks.
        let mut crossfade = vec![0.5_f32; 512 * 2];
        p.process(&mut crossfade).unwrap();
        assert!(
            crossfade.iter().all(|&s| (s - 0.5).abs() < 1e-5),
            "dropout or click during deferred lookahead crossfade"
        );
        assert_eq!(p.lookahead_xfade_left, 0);
    }

    #[test]
    fn live_bypass_exit_with_combined_delay_and_lookahead_has_no_silence_or_jumps() {
        for (delay, lookahead) in [(480_u32, 480_u32), (480_u32, 48_u32)] {
            let mut cfg = Config {
                channels: 2,
                bypass: 1,
                master: 1.0,
                limiter: 1,
                ceiling: 0.99,
                lookahead_frames: lookahead,
                ..Config::default()
            };
            cfg.delay_frames[0] = delay;
            cfg.delay_frames[1] = delay;

            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            // Process 100 frames in bypass (< delay), then exit bypass and process 1,536 frames.
            let mut bypass_block = vec![0.5_f32; 100 * 2];
            p.process(&mut bypass_block).unwrap();
            assert_eq!(p.delay_valid_frames, 100);
            assert_eq!(p.pending_valid_frames, 100);
            assert_eq!(p.serial_pending_valid_frames, 0);

            let mut active_cfg = cfg;
            active_cfg.bypass = 0;
            live.publish(active_cfg).unwrap();

            let mut after_exit = vec![0.5_f32; 1536 * 2];
            p.process(&mut after_exit).unwrap();

            let silent_frames = (0..1536)
                .filter(|&f| after_exit[f * 2].abs() < 1e-6 && after_exit[f * 2 + 1].abs() < 1e-6)
                .count();
            let mut max_jump = 0.0_f32;
            for f in 1..1536 {
                for ch in 0..2 {
                    max_jump =
                        max_jump.max((after_exit[f * 2 + ch] - after_exit[(f - 1) * 2 + ch]).abs());
                }
            }
            assert_eq!(
                silent_frames, 0,
                "delay={delay}, lookahead={lookahead}: unexpected silent frames after bypass exit"
            );
            assert!(
                max_jump < 1e-5,
                "delay={delay}, lookahead={lookahead}: unexpected jump {max_jump} after bypass exit"
            );
            assert!(
                after_exit.iter().all(|&s| (s - 0.5).abs() < 1e-5),
                "delay={delay}, lookahead={lookahead}: unexpected sample excursion (min={}, max={})",
                after_exit.iter().copied().fold(f32::INFINITY, f32::min),
                after_exit.iter().copied().fold(f32::NEG_INFINITY, f32::max),
            );
            assert_eq!(p.bypass_mix, 0.0);
            assert_eq!(p.lookahead_xfade_left, 0);
        }
    }

    #[test]
    fn live_bypass_exit_warms_calibrated_master_and_trim_without_abrupt_jumps() {
        // Case 1: master=0, delay=480, lookahead=48 after 512 bypass frames must smoothly fade
        // from dry 0.5 to mute 0.0 without staying at 0.5 and jumping at frame 528.
        {
            let mut cfg = Config {
                channels: 2,
                bypass: 1,
                master: 0.0,
                limiter: 1,
                ceiling: 0.99,
                lookahead_frames: 48,
                ..Config::default()
            };
            cfg.delay_frames[0] = 480;
            cfg.delay_frames[1] = 480;

            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            let mut bypass_block = vec![0.5_f32; 512 * 2];
            let expected_bypass = bypass_block.clone();
            p.process(&mut bypass_block).unwrap();
            assert_eq!(bypass_block, expected_bypass);

            let mut active_cfg = cfg;
            active_cfg.bypass = 0;
            live.publish(active_cfg).unwrap();

            let mut after_exit = vec![0.5_f32; 1536 * 2];
            p.process(&mut after_exit).unwrap();

            let mut max_step = 0.0_f32;
            for f in 1..1536 {
                for ch in 0..2 {
                    max_step =
                        max_step.max((after_exit[f * 2 + ch] - after_exit[(f - 1) * 2 + ch]).abs());
                }
            }
            let expected_step = 0.5_f32 / XFADE_FRAMES as f32;
            assert!(
                max_step <= expected_step + 1e-5,
                "master=0 bypass exit had abrupt jump: max_step={max_step}, expected<={expected_step}"
            );
            assert!(
                after_exit[400 * 2..].iter().all(|&s| s.abs() < 1e-6),
                "master=0 did not settle to mute smoothly"
            );
            assert_eq!(p.bypass_mix, 0.0);
        }

        // Case 2: non-unity master and asymmetric per-channel trim + delay.
        {
            let mut cfg = Config {
                channels: 2,
                bypass: 1,
                master: 0.5,
                limiter: 1,
                ceiling: 0.99,
                lookahead_frames: 48,
                ..Config::default()
            };
            cfg.trim[0] = 1.0;
            cfg.trim[1] = 0.4;
            cfg.delay_frames[0] = 480;
            cfg.delay_frames[1] = 240;

            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            let mut bypass_block = vec![0.5_f32; 600 * 2];
            p.process(&mut bypass_block).unwrap();

            let mut active_cfg = cfg;
            active_cfg.bypass = 0;
            live.publish(active_cfg).unwrap();

            let mut after_exit = vec![0.5_f32; 1024 * 2];
            p.process(&mut after_exit).unwrap();

            let mut max_step = 0.0_f32;
            for f in 1..1024 {
                for ch in 0..2 {
                    max_step =
                        max_step.max((after_exit[f * 2 + ch] - after_exit[(f - 1) * 2 + ch]).abs());
                }
            }
            let expected_step = 0.4_f32 / XFADE_FRAMES as f32;
            assert!(
                max_step <= expected_step + 1e-5,
                "calibrated master/trim bypass exit jumped: max_step={max_step}"
            );
            assert!((after_exit[1023 * 2] - 0.25).abs() < 1e-5);
            assert!((after_exit[1023 * 2 + 1] - 0.10).abs() < 1e-5);
            assert_eq!(p.bypass_mix, 0.0);
        }
    }

    #[test]
    fn active_live_delay_increase_defers_crossfade_and_retains_old_tap_with_lookahead() {
        let cfg = Config {
            channels: 2,
            bypass: 0,
            master: 1.0,
            limiter: 1,
            ceiling: 0.99,
            lookahead_frames: 48,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        // Warm 100 active frames with delay = 0 and lookahead = 48.
        let mut warmup = vec![0.5_f32; 100 * 2];
        p.process(&mut warmup).unwrap();
        assert_eq!(p.delay_valid_frames, 100);
        assert_eq!(p.pending_valid_frames, 100);
        assert!(warmup[48 * 2..].iter().all(|&s| (s - 0.5).abs() < 1e-6));

        // Increase both channel delays 0 -> 480 while active.
        let mut next = cfg;
        next.delay_frames[0] = 480;
        next.delay_frames[1] = 480;
        live.publish(next).unwrap();

        // Next 380 frames prime the delay ring while retaining the old valid tap (0.5).
        let mut priming = vec![0.5_f32; 380 * 2];
        p.process(&mut priming).unwrap();
        assert!(
            priming.iter().all(|&s| (s - 0.5).abs() < 1e-5),
            "silent dropout or jump while priming active delay increase"
        );
        assert_eq!(p.delay_valid_frames, 480);
        assert_eq!(p.delay_xfade_left, XFADE_FRAMES);

        // Once primed, the 256-frame delay crossfade completes smoothly with zero silent frames.
        let mut settled = vec![0.5_f32; 1024 * 2];
        p.process(&mut settled).unwrap();
        let silent_frames = (0..1024)
            .filter(|&f| settled[f * 2].abs() < 1e-6 && settled[f * 2 + 1].abs() < 1e-6)
            .count();
        assert_eq!(
            silent_frames, 0,
            "silent frames during active delay crossfade"
        );
        assert!(
            settled.iter().all(|&s| (s - 0.5).abs() < 1e-5),
            "excursion during active delay crossfade"
        );
        assert_eq!(p.delay_xfade_left, 0);
    }

    #[test]
    fn asymmetric_delay_preserves_per_channel_startup_padding_and_impulses_with_lookahead() {
        for attach_live in [false, true] {
            let mut cfg = Config {
                channels: 2,
                bypass: 0,
                master: 1.0,
                limiter: 1,
                ceiling: 0.99,
                lookahead_frames: 48,
                ..Config::default()
            };
            cfg.delay_frames[0] = 0;
            cfg.delay_frames[1] = 480;

            let mut p = Processor::new(cfg).unwrap();
            let _live = attach_live.then(|| p.attach_live_control());

            let mut pcm = vec![0.0_f32; 1024 * 2];
            pcm[0] = 0.5;
            pcm[1] = 0.5;
            p.process(&mut pcm).unwrap();

            assert!(
                (pcm[48 * 2] - 0.5).abs() < 1e-6,
                "attach_live={attach_live}: left impulse missing at frame 48 (got {})",
                pcm[48 * 2]
            );
            assert!(
                (pcm[528 * 2 + 1] - 0.5).abs() < 1e-6,
                "attach_live={attach_live}: right impulse missing at frame 528 (got {})",
                pcm[528 * 2 + 1]
            );
            for f in 0..1024 {
                let expected_l = if f == 48 { 0.5 } else { 0.0 };
                let expected_r = if f == 528 { 0.5 } else { 0.0 };
                assert!(
                    (pcm[f * 2] - expected_l).abs() < 1e-6,
                    "attach_live={attach_live}: unexpected left sample at frame {f}: {}",
                    pcm[f * 2]
                );
                assert!(
                    (pcm[f * 2 + 1] - expected_r).abs() < 1e-6,
                    "attach_live={attach_live}: unexpected right sample at frame {f}: {}",
                    pcm[f * 2 + 1]
                );
            }
        }
    }

    #[test]
    fn live_bypass_entry_with_simultaneous_delay_increase_preserves_wet_tap_then_reprimes_once_dry()
    {
        let cfg = Config {
            channels: 2,
            bypass: 0,
            master: 1.0,
            limiter: 1,
            ceiling: 0.99,
            lookahead_frames: 48,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        // Warm 1024 active frames at constant stereo 0.5 with delay = 0 and lookahead = 48.
        let mut warmup = vec![0.5_f32; 1024 * 2];
        p.process(&mut warmup).unwrap();
        assert!(warmup[48 * 2..].iter().all(|&s| (s - 0.5).abs() < 1e-6));

        // Publish bypass=1 and both delays 480 together while wet path is audible.
        let mut next = cfg;
        next.bypass = 1;
        next.delay_frames[0] = 480;
        next.delay_frames[1] = 480;
        live.publish(next).unwrap();

        // Bypass-entry crossfade (256 frames) must stay continuously at 0.5 without dropping,
        // then trigger re-priming once bypass_mix reaches 1.0 (dry).
        let mut entry = vec![0.5_f32; XFADE_FRAMES as usize * 2];
        p.process(&mut entry).unwrap();
        assert!(
            entry.iter().all(|&s| (s - 0.5).abs() < 1e-5),
            "dropout or dip during bypass entry with delay change (first={}, min={}, max={})",
            entry[0],
            entry.iter().copied().fold(f32::INFINITY, f32::min),
            entry.iter().copied().fold(f32::NEG_INFINITY, f32::max),
        );
        assert_eq!(p.bypass_mix, 1.0);
        assert_eq!(p.serial_pending_valid_frames, 0);
        assert!(!p.reprime_pending_on_dry);

        // Once dry, bypass warming re-primes serial pending history from the new 480-frame delay.
        let mut dry_warm = vec![0.5_f32; 64 * 2];
        p.process(&mut dry_warm).unwrap();
        assert!(dry_warm.iter().all(|&s| s == 0.5));
        assert_eq!(p.serial_pending_valid_frames, 64);

        // Exiting bypass after re-priming stays continuous at 0.5 with zero dropouts.
        let mut exit_cfg = next;
        exit_cfg.bypass = 0;
        live.publish(exit_cfg).unwrap();
        let mut after_exit = vec![0.5_f32; 512 * 2];
        p.process(&mut after_exit).unwrap();
        assert!(
            after_exit.iter().all(|&s| (s - 0.5).abs() < 1e-5),
            "dropout or jump on bypass exit after re-priming"
        );
        assert_eq!(p.bypass_mix, 0.0);
    }

    fn analytical_biquad_mag_db(band: &EqBand, probe_hz: f64, sr: f64) -> f64 {
        let stage = BiquadStage::from_band(band, sr);
        let w = std::f64::consts::TAU * probe_hz / sr;
        let cos_w = w.cos();
        let sin_w = w.sin();
        let cos_2w = (2.0 * w).cos();
        let sin_2w = (2.0 * w).sin();
        let num_re = stage.b0 + stage.b1 * cos_w + stage.b2 * cos_2w;
        let num_im = -(stage.b1 * sin_w + stage.b2 * sin_2w);
        let den_re = 1.0 + stage.a1 * cos_w + stage.a2 * cos_2w;
        let den_im = -(stage.a1 * sin_w + stage.a2 * sin_2w);
        let num_mag = (num_re * num_re + num_im * num_im).sqrt();
        let den_mag = (den_re * den_re + den_im * den_im).sqrt();
        20.0 * (num_mag / den_mag).max(1e-12).log10()
    }

    fn measure_steady_state_gain_db(band: EqBand, probe_hz: f64) -> f64 {
        let mut cfg = Config {
            channels: 1,
            limiter: 0,
            eq_enabled: 1,
            eq_global_count: 1,
            ..Config::default()
        };
        cfg.eq_global_bands[0] = band;
        let mut proc = Processor::new(cfg).unwrap();
        let frames = 24000usize;
        let mut pcm: Vec<f32> = (0..frames)
            .map(|i| (0.25 * (std::f64::consts::TAU * probe_hz * i as f64 / 48000.0).sin()) as f32)
            .collect();
        proc.process(&mut pcm).unwrap();
        let tail = &pcm[frames / 2..];
        let rms_out =
            (tail.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / tail.len() as f64).sqrt();
        let rms_in = 0.25 / std::f64::consts::SQRT_2;
        20.0 * (rms_out / rms_in).max(1e-12).log10()
    }

    #[test]
    fn parametric_eq_all_seven_filter_types_match_analytical_response() {
        let cases: &[(&str, EqBand, &[f64])] = &[
            (
                "PK",
                EqBand {
                    enabled: 1,
                    filter_type: EQ_FILTER_PK,
                    frequency_hz: 1000.0,
                    gain_db: 6.0,
                    q: 2.0,
                },
                &[200.0, 1000.0, 4000.0],
            ),
            (
                "LS",
                EqBand {
                    enabled: 1,
                    filter_type: EQ_FILTER_LS,
                    frequency_hz: 200.0,
                    gain_db: -6.0,
                    q: 0.707,
                },
                &[40.0, 200.0, 4000.0],
            ),
            (
                "HS",
                EqBand {
                    enabled: 1,
                    filter_type: EQ_FILTER_HS,
                    frequency_hz: 4000.0,
                    gain_db: 4.5,
                    q: 0.707,
                },
                &[200.0, 4000.0, 12000.0],
            ),
            (
                "LP",
                EqBand {
                    enabled: 1,
                    filter_type: EQ_FILTER_LP,
                    frequency_hz: 1000.0,
                    gain_db: 0.0,
                    q: 0.707,
                },
                &[200.0, 1000.0, 4000.0],
            ),
            (
                "HP",
                EqBand {
                    enabled: 1,
                    filter_type: EQ_FILTER_HP,
                    frequency_hz: 1000.0,
                    gain_db: 0.0,
                    q: 0.707,
                },
                &[250.0, 1000.0, 4000.0],
            ),
            (
                "NO",
                EqBand {
                    enabled: 1,
                    filter_type: EQ_FILTER_NO,
                    frequency_hz: 1000.0,
                    gain_db: 0.0,
                    q: 2.0,
                },
                &[200.0, 800.0, 4000.0],
            ),
            (
                "AP",
                EqBand {
                    enabled: 1,
                    filter_type: EQ_FILTER_AP,
                    frequency_hz: 1000.0,
                    gain_db: 0.0,
                    q: 1.0,
                },
                &[200.0, 1000.0, 4000.0],
            ),
        ];

        for &(name, band, freqs) in cases {
            for &hz in freqs {
                let expected = analytical_biquad_mag_db(&band, hz, 48000.0);
                let measured = measure_steady_state_gain_db(band, hz);
                assert!(
                    (measured - expected).abs() < 0.05,
                    "{name} at {hz} Hz: measured={measured:.4} dB expected={expected:.4} dB"
                );
            }
        }
        // Verify Notch rejects center frequency deeply.
        let notch = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_NO,
            frequency_hz: 1000.0,
            gain_db: 0.0,
            q: 4.0,
        };
        let notch_center = measure_steady_state_gain_db(notch, 1000.0);
        assert!(
            notch_center < -40.0,
            "Notch center attenuation too weak: {notch_center:.2} dB"
        );
    }

    #[test]
    fn parametric_eq_per_channel_preamp_neutral_and_limiter_ceiling() {
        // 1. Neutral EQ config preserves bit-exact passthrough.
        let mut neutral_cfg = Config {
            channels: 2,
            limiter: 0,
            eq_enabled: 1,
            eq_preamp_db: 0.0,
            eq_global_count: 1,
            ..Config::default()
        };
        neutral_cfg.eq_global_bands[0] = EqBand {
            enabled: 0,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 1000.0,
            gain_db: 12.0,
            q: 1.0,
        };
        assert!(neutral_cfg.neutral());
        let mut p_neutral = Processor::new(neutral_cfg).unwrap();
        let mut samples = [0.1234567_f32, -0.7654321, 0.0, -0.0];
        let before = samples.map(f32::to_bits);
        p_neutral.process(&mut samples).unwrap();
        assert_eq!(samples.map(f32::to_bits), before);

        // 2. Per-channel isolation: channel 0 gets +6 dB PK at 1 kHz, channel 1 stays flat.
        let mut ch_cfg = Config {
            channels: 2,
            limiter: 0,
            eq_enabled: 1,
            eq_preamp_db: -3.0,
            ..Config::default()
        };
        ch_cfg.eq_channel_counts[0] = 1;
        ch_cfg.eq_channel_bands[0][0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 1000.0,
            gain_db: 6.0,
            q: 1.41,
        };
        let mut p_ch = Processor::new(ch_cfg).unwrap();
        let frames = 16000usize;
        let mut stereo = vec![0.0_f32; frames * 2];
        for i in 0..frames {
            let s = (0.2 * (std::f64::consts::TAU * 1000.0 * i as f64 / 48000.0).sin()) as f32;
            stereo[i * 2] = s;
            stereo[i * 2 + 1] = s;
        }
        p_ch.process(&mut stereo).unwrap();
        let tail = &stereo[frames..];
        let rms0 = (tail
            .chunks_exact(2)
            .map(|f| (f[0] as f64).powi(2))
            .sum::<f64>()
            / (tail.len() / 2) as f64)
            .sqrt();
        let rms1 = (tail
            .chunks_exact(2)
            .map(|f| (f[1] as f64).powi(2))
            .sum::<f64>()
            / (tail.len() / 2) as f64)
            .sqrt();
        let rms_in = 0.2 / std::f64::consts::SQRT_2;
        let db0 = 20.0 * (rms0 / rms_in).log10();
        let db1 = 20.0 * (rms1 / rms_in).log10();
        assert!((db0 - 3.0).abs() < 0.05, "ch0 expected +3 dB, got {db0:.4}");
        assert!(
            (db1 - (-3.0)).abs() < 0.05,
            "ch1 expected -3 dB, got {db1:.4}"
        );

        // 3. Extreme +24 dB EQ boost stays finite and strictly within limiter ceiling.
        let mut hot_cfg = Config {
            channels: 2,
            limiter: 1,
            ceiling: 0.9,
            lookahead_frames: 48,
            eq_enabled: 1,
            eq_preamp_db: 12.0,
            eq_global_count: 1,
            ..Config::default()
        };
        hot_cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 1000.0,
            gain_db: 24.0,
            q: 1.0,
        };
        let mut p_hot = Processor::new(hot_cfg).unwrap();
        let mut hot_pcm = vec![0.0_f32; 8000 * 2];
        for i in 0..8000 {
            let s = (0.8 * (std::f64::consts::TAU * 1000.0 * i as f64 / 48000.0).sin()) as f32;
            hot_pcm[i * 2] = s;
            hot_pcm[i * 2 + 1] = s;
        }
        p_hot.process(&mut hot_pcm).unwrap();
        assert!(
            hot_pcm.iter().all(|&s| s.is_finite() && s.abs() <= 0.90001),
            "Limiter ceiling violated under +24 dB EQ boost"
        );
    }

    #[test]
    fn parametric_eq_validation_rejects_out_of_range_values() {
        let mut cfg = Config {
            channels: 2,
            eq_enabled: 1,
            eq_global_count: 1,
            ..Config::default()
        };
        cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 1000.0,
            gain_db: 0.0,
            q: 1.41,
        };
        assert!(cfg.validate().is_ok());

        for bad_freq in [9.9, 23901.0, f64::NAN, f64::INFINITY] {
            let mut bad = cfg;
            bad.eq_global_bands[0].frequency_hz = bad_freq;
            assert!(bad.validate().is_err());
        }
        for bad_gain in [-24.1, 24.1, f64::NAN] {
            let mut bad = cfg;
            bad.eq_global_bands[0].gain_db = bad_gain;
            assert!(bad.validate().is_err());
        }
        for bad_q in [0.09, 30.1, f64::NAN] {
            let mut bad = cfg;
            bad.eq_global_bands[0].q = bad_q;
            assert!(bad.validate().is_err());
        }
        let mut bad_preamp = cfg;
        bad_preamp.eq_preamp_db = 25.0;
        assert!(bad_preamp.validate().is_err());
        let mut bad_type = cfg;
        bad_type.eq_global_bands[0].filter_type = 7;
        assert!(bad_type.validate().is_err());
    }

    #[test]
    fn live_eq_updates_and_bypass_toggle_are_click_free_and_bounded() {
        let initial = Config {
            channels: 2,
            limiter: 1,
            ceiling: 0.95,
            lookahead_frames: 48,
            eq_enabled: 0,
            ..Config::default()
        };
        let mut p = Processor::new(initial).unwrap();
        let live = p.attach_live_control();

        let make_block = |start_frame: usize, frames: usize| -> Vec<f32> {
            let mut buf = vec![0.0_f32; frames * 2];
            for i in 0..frames {
                let s = (0.3
                    * (std::f64::consts::TAU * 440.0 * (start_frame + i) as f64 / 48000.0).sin())
                    as f32;
                buf[i * 2] = s;
                buf[i * 2 + 1] = s;
            }
            buf
        };

        let mut b0 = make_block(0, 1024);
        p.process(&mut b0).unwrap();

        // Publish live EQ boost + shelf
        let mut eq_on = initial;
        eq_on.eq_enabled = 1;
        eq_on.eq_preamp_db = -2.0;
        eq_on.eq_global_count = 1;
        eq_on.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 440.0,
            gain_db: 6.0,
            q: 1.5,
        };
        live.publish(eq_on).unwrap();

        let mut b1 = make_block(1024, 1024);
        p.process(&mut b1).unwrap();
        assert!(b1.iter().all(|&s| s.is_finite() && s.abs() <= 0.95001));
        let max_step_on = b1
            .chunks_exact(2)
            .collect::<Vec<_>>()
            .windows(2)
            .map(|w| (w[1][0] - w[0][0]).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_step_on < 0.08,
            "Click detected on live EQ enable: max_step={max_step_on}"
        );

        // Toggle EQ off live
        let mut eq_off = eq_on;
        eq_off.eq_enabled = 0;
        live.publish(eq_off).unwrap();

        let mut b2 = make_block(2048, 1024);
        p.process(&mut b2).unwrap();
        assert!(b2.iter().all(|&s| s.is_finite() && s.abs() <= 0.95001));
        let max_step_off = b2
            .chunks_exact(2)
            .collect::<Vec<_>>()
            .windows(2)
            .map(|w| (w[1][0] - w[0][0]).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_step_off < 0.08,
            "Click detected on live EQ disable: max_step={max_step_off}"
        );
    }

    fn hot_sine_block(
        start_frame: usize,
        frames: usize,
        channels: usize,
        freq_hz: f64,
        amp: f64,
        phase_rad: f64,
    ) -> Vec<f32> {
        let mut out = vec![0.0_f32; frames * channels];
        for f in 0..frames {
            let t = (start_frame + f) as f64 / 48_000.0;
            let s = (amp * (2.0 * std::f64::consts::PI * freq_hz * t + phase_rad).sin()) as f32;
            for ch in 0..channels {
                out[f * channels + ch] = s;
            }
        }
        out
    }

    fn max_abs_d2_ch0(samples: &[f32], channels: usize) -> f64 {
        let frames = samples.len() / channels;
        let mut max_d2 = 0.0_f64;
        for f in 2..frames {
            let x0 = samples[(f - 2) * channels] as f64;
            let x1 = samples[(f - 1) * channels] as f64;
            let x2 = samples[f * channels] as f64;
            max_d2 = max_d2.max((x2 - 2.0 * x1 + x0).abs());
        }
        max_d2
    }

    #[test]
    fn live_limiter_enable_primes_state_and_isolates_crossfade_on_hot_1khz_and_750hz() {
        let amp = 10f64.powf(3.0 / 20.0); // +3 dBFS (~1.412538)
        let ceiling = 0.99_f64;
        let channels = 2_usize;

        // 1 kHz peak phase (phase = pi/2 so frame 0 of transition is a peak) and
        // zero-crossing phase (phase = 0.0 so frame 0 of transition is a zero-crossing).
        for (label, phase_rad) in [
            ("1khz_peak", std::f64::consts::FRAC_PI_2),
            ("1khz_zero", 0.0_f64),
        ] {
            let cfg = Config {
                channels: channels as u32,
                bypass: 0,
                master: 1.0,
                limiter: 0,
                ceiling,
                lookahead_frames: 48,
                release_ms: 50.0,
                ..Config::default()
            };
            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            let warm_frames = 480; // exact 10 cycles of 1 kHz
            let mut warm = hot_sine_block(0, warm_frames, channels, 1000.0, amp, phase_rad);
            p.process(&mut warm).unwrap();
            let pre_last = warm[(warm_frames - 1) * channels] as f64;

            let mut next = cfg;
            next.limiter = 1;
            live.publish(next).unwrap();

            let post_frames = 512;
            let mut post =
                hot_sine_block(warm_frames, post_frames, channels, 1000.0, amp, phase_rad);
            p.process(&mut post).unwrap();

            // Check frame-0 step against natural sine step (~0.185 at zero crossing, ~0.012 at peak).
            let expected_natural_step = (amp
                * (2.0 * std::f64::consts::PI * 1000.0 * warm_frames as f64 / 48_000.0
                    + phase_rad)
                    .sin()
                - pre_last)
                .abs();
            let frame0_step = (post[0] as f64 - pre_last).abs();
            assert!(
                (frame0_step - expected_natural_step).abs() < 0.01,
                "{label}: frame-0 snap too large: step={frame0_step:.6}, natural={expected_natural_step:.6}"
            );

            // Stitch last 2 warmup frames + post frames to measure curvature across boundary.
            let mut stitched = Vec::with_capacity((2 + post_frames) * channels);
            stitched.extend_from_slice(&warm[(warm_frames - 2) * channels..]);
            stitched.extend_from_slice(&post);
            let d2 = max_abs_d2_ch0(&stitched, channels);
            assert!(
                d2 < 0.035,
                "{label}: excessive curvature across limiter enable (max |d2|={d2:.6})"
            );

            // Post-crossfade output must strictly obey ceiling.
            let post_xfade_peak = post[XFADE_FRAMES as usize * channels..]
                .iter()
                .map(|x| (*x as f64).abs())
                .fold(0.0_f64, f64::max);
            assert!(
                post_xfade_peak <= ceiling + 1e-4,
                "{label}: post-crossfade peak {post_xfade_peak:.6} exceeded ceiling {ceiling}"
            );
            assert_eq!(p.lookahead_xfade_left, 0);
        }

        // 750 Hz quadrature sine: period = 64 frames, lookahead = 48 frames (270 deg quadrature).
        {
            let cfg = Config {
                channels: channels as u32,
                bypass: 0,
                master: 1.0,
                limiter: 0,
                ceiling,
                lookahead_frames: 48,
                release_ms: 50.0,
                ..Config::default()
            };
            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            let warm_frames = 512; // exact 8 cycles of 750 Hz
            let mut warm = hot_sine_block(0, warm_frames, channels, 750.0, amp, 0.0);
            p.process(&mut warm).unwrap();

            let mut next = cfg;
            next.limiter = 1;
            live.publish(next).unwrap();

            let post_frames = 512;
            let mut post = hot_sine_block(warm_frames, post_frames, channels, 750.0, amp, 0.0);
            p.process(&mut post).unwrap();

            let mut stitched = Vec::with_capacity((2 + post_frames) * channels);
            stitched.extend_from_slice(&warm[(warm_frames - 2) * channels..]);
            stitched.extend_from_slice(&post);
            let d2 = max_abs_d2_ch0(&stitched, channels);
            assert!(
                d2 < 0.025,
                "750hz_quadrature: excessive curvature across limiter enable (max |d2|={d2:.6})"
            );

            let post_xfade_peak = post[XFADE_FRAMES as usize * channels..]
                .iter()
                .map(|x| (*x as f64).abs())
                .fold(0.0_f64, f64::max);
            assert!(
                post_xfade_peak <= ceiling + 1e-4,
                "750hz_quadrature: post-crossfade peak {post_xfade_peak:.6} exceeded ceiling {ceiling}"
            );
        }

        // Zero-lookahead limiter: 0 -> 1 must still crossfade smoothly over XFADE_FRAMES.
        {
            let cfg = Config {
                channels: channels as u32,
                bypass: 0,
                master: 1.0,
                limiter: 0,
                ceiling,
                lookahead_frames: 0,
                release_ms: 50.0,
                ..Config::default()
            };
            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            let warm_frames = 480;
            let mut warm = hot_sine_block(
                0,
                warm_frames,
                channels,
                1000.0,
                amp,
                std::f64::consts::FRAC_PI_2,
            );
            p.process(&mut warm).unwrap();
            let pre_last = warm[(warm_frames - 1) * channels] as f64;

            let mut next = cfg;
            next.limiter = 1;
            live.publish(next).unwrap();

            let post_frames = 512;
            let mut post = hot_sine_block(
                warm_frames,
                post_frames,
                channels,
                1000.0,
                amp,
                std::f64::consts::FRAC_PI_2,
            );
            p.process(&mut post).unwrap();

            let frame0_step = (post[0] as f64 - pre_last).abs();
            assert!(
                frame0_step < 0.025,
                "lookahead0_enable: frame-0 snap too large: {frame0_step:.6}"
            );
            let post_xfade_peak = post[XFADE_FRAMES as usize * channels..]
                .iter()
                .map(|x| (*x as f64).abs())
                .fold(0.0_f64, f64::max);
            assert!(
                post_xfade_peak <= ceiling + 1e-4,
                "lookahead0_enable: post-crossfade peak {post_xfade_peak:.6} exceeded ceiling {ceiling}"
            );
            assert_eq!(p.lookahead_xfade_left, 0);
        }
    }

    #[test]
    fn live_limiter_disable_scales_and_crossfades_previous_tap_on_hot_1khz_and_750hz() {
        let amp = 10f64.powf(3.0 / 20.0); // +3 dBFS (~1.412538)
        let ceiling = 0.99_f64;
        let channels = 2_usize;

        // Positive lookahead (48) and zero lookahead (0) across peak and zero-crossing phases.
        for &lookahead_frames in &[48_u32, 0_u32] {
            for (phase_label, phase_rad) in [
                ("1khz_peak", std::f64::consts::FRAC_PI_2),
                ("1khz_zero", 0.0_f64),
            ] {
                let label = format!("la{lookahead_frames}_{phase_label}");
                let cfg = Config {
                    channels: channels as u32,
                    bypass: 0,
                    master: 1.0,
                    limiter: 1,
                    ceiling,
                    lookahead_frames,
                    release_ms: 50.0,
                    ..Config::default()
                };
                let mut p = Processor::new(cfg).unwrap();
                let live = p.attach_live_control();

                let warm_frames = 480; // exact 10 cycles of 1 kHz
                let mut warm = hot_sine_block(0, warm_frames, channels, 1000.0, amp, phase_rad);
                p.process(&mut warm).unwrap();
                let pre_last = warm[(warm_frames - 1) * channels] as f64;
                assert!(
                    p.envelope < 0.8,
                    "{label}: expected active gain reduction before disable, got envelope={}",
                    p.envelope
                );

                let mut next = cfg;
                next.limiter = 0;
                live.publish(next).unwrap();

                let post_frames = 512;
                let mut post =
                    hot_sine_block(warm_frames, post_frames, channels, 1000.0, amp, phase_rad);
                p.process(&mut post).unwrap();

                // Stitch last 2 warmup frames + post frames to measure curvature across boundary.
                let mut stitched = Vec::with_capacity((2 + post_frames) * channels);
                stitched.extend_from_slice(&warm[(warm_frames - 2) * channels..]);
                stitched.extend_from_slice(&post);
                let d2 = max_abs_d2_ch0(&stitched, channels);
                assert!(
                    d2 < 0.035,
                    "{label}: excessive curvature across limiter disable (max |d2|={d2:.6})"
                );

                // Frame-0 step must stay close to the attenuated sine's natural step.
                let natural_attenuated_step = (warm[(warm_frames - 1) * channels] as f64
                    - warm[(warm_frames - 2) * channels] as f64)
                    .abs();
                let frame0_step = (post[0] as f64 - pre_last).abs();
                assert!(
                    (frame0_step - natural_attenuated_step).abs() < 0.035,
                    "{label}: frame-0 step too large: step={frame0_step:.6}, prev_step={natural_attenuated_step:.6}"
                );

                // Post-crossfade output must recover full unscaled peak (~+3 dBFS).
                let post_xfade_peak = post[XFADE_FRAMES as usize * channels..]
                    .iter()
                    .map(|x| (*x as f64).abs())
                    .fold(0.0_f64, f64::max);
                assert!(
                    (post_xfade_peak - amp).abs() < 1e-3,
                    "{label}: post-crossfade peak {post_xfade_peak:.6} did not recover unscaled amp {amp:.6}"
                );
                assert_eq!(p.lookahead_xfade_left, 0);
                assert_eq!(p.envelope, 1.0);
                assert_eq!(p.release_gain, 1.0);
            }
        }

        // 750 Hz quadrature sine: period = 64 frames, lookahead = 48 frames (270 deg quadrature).
        {
            let cfg = Config {
                channels: channels as u32,
                bypass: 0,
                master: 1.0,
                limiter: 1,
                ceiling,
                lookahead_frames: 48,
                release_ms: 50.0,
                ..Config::default()
            };
            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            let warm_frames = 512; // exact 8 cycles of 750 Hz
            let mut warm = hot_sine_block(0, warm_frames, channels, 750.0, amp, 0.0);
            p.process(&mut warm).unwrap();

            let mut next = cfg;
            next.limiter = 0;
            live.publish(next).unwrap();

            let post_frames = 512;
            let mut post = hot_sine_block(warm_frames, post_frames, channels, 750.0, amp, 0.0);
            p.process(&mut post).unwrap();

            let mut stitched = Vec::with_capacity((2 + post_frames) * channels);
            stitched.extend_from_slice(&warm[(warm_frames - 2) * channels..]);
            stitched.extend_from_slice(&post);
            let d2 = max_abs_d2_ch0(&stitched, channels);
            assert!(
                d2 < 0.035,
                "750hz_quadrature_disable: excessive curvature across limiter disable (max |d2|={d2:.6})"
            );

            let post_xfade_peak = post[XFADE_FRAMES as usize * channels..]
                .iter()
                .map(|x| (*x as f64).abs())
                .fold(0.0_f64, f64::max);
            assert!(
                (post_xfade_peak - amp).abs() < 1e-3,
                "750hz_quadrature_disable: post-crossfade peak {post_xfade_peak:.6} did not recover unscaled amp {amp:.6}"
            );
            assert_eq!(p.lookahead_xfade_left, 0);
            assert_eq!(p.envelope, 1.0);
        }

        // Mid-crossfade rapid toggle in both directions (1 -> 0 -> 1 and 0 -> 1 -> 0) on constant
        // input (ceiling 0.5, input 1.0) and hot +3 dBFS 1 kHz sine for both lookahead 48 and 0.
        for &lookahead_frames in &[48_u32, 0_u32] {
            let dc_ceiling = 0.5_f64;
            let expected_step = (1.0 - dc_ceiling) / XFADE_FRAMES as f64;
            let half_xfade = (XFADE_FRAMES / 2) as usize;

            // 1 -> 0 -> 1 on constant 1.0 input.
            {
                let cfg = Config {
                    channels: channels as u32,
                    bypass: 0,
                    master: 1.0,
                    limiter: 1,
                    ceiling: dc_ceiling,
                    lookahead_frames,
                    release_ms: 50.0,
                    ..Config::default()
                };
                let mut p = Processor::new(cfg).unwrap();
                let live = p.attach_live_control();

                let warm_frames = 512;
                let mut warm = vec![1.0_f32; warm_frames * channels];
                p.process(&mut warm).unwrap();
                let settled_pre = warm[(warm_frames - 1) * channels] as f64;
                assert!(
                    (settled_pre - dc_ceiling).abs() < 1e-4,
                    "dc_1_0_1_la{lookahead_frames}: expected settled output {dc_ceiling}, got {settled_pre:.6}"
                );

                let mut disabled = cfg;
                disabled.limiter = 0;
                live.publish(disabled).unwrap();

                let mut mid = vec![1.0_f32; half_xfade * channels];
                p.process(&mut mid).unwrap();
                assert_eq!(p.lookahead_xfade_left, XFADE_FRAMES / 2);
                let mid_last = mid[(half_xfade - 1) * channels] as f64;
                assert!(
                    (mid_last - 0.75).abs() < 1e-4,
                    "dc_1_0_1_la{lookahead_frames}: expected mid-fade output 0.75, got {mid_last:.6}"
                );

                live.publish(cfg).unwrap();
                let recover_frames = 256;
                let mut recover = vec![1.0_f32; recover_frames * channels];
                p.process(&mut recover).unwrap();

                let boundary_step = (recover[0] as f64 - mid_last).abs();
                assert!(
                    (boundary_step - expected_step).abs() < 1e-4,
                    "dc_1_0_1_la{lookahead_frames}: reversal boundary step {boundary_step:.6} != expected {expected_step:.6} (mid_last={mid_last:.6}, next={:.6})",
                    recover[0]
                );
                let expected_first_recover = 0.75 - expected_step; // 0.748046875
                assert!(
                    (recover[0] as f64 - expected_first_recover).abs() < 1e-4,
                    "dc_1_0_1_la{lookahead_frames}: expected first reversed sample {expected_first_recover:.9}, got {:.9}",
                    recover[0]
                );

                let mut stitched = Vec::with_capacity((2 + half_xfade + recover_frames) * channels);
                stitched.extend_from_slice(&warm[(warm_frames - 2) * channels..]);
                stitched.extend_from_slice(&mid);
                stitched.extend_from_slice(&recover);
                for w in stitched
                    .chunks_exact(channels)
                    .collect::<Vec<_>>()
                    .windows(2)
                {
                    let step = (w[1][0] as f64 - w[0][0] as f64).abs();
                    assert!(
                        step <= expected_step + 1e-4,
                        "dc_1_0_1_la{lookahead_frames}: excessive sample step {step:.6} > {expected_step:.6}"
                    );
                }

                let settled_post = recover[(recover_frames - 1) * channels] as f64;
                assert!(
                    (settled_post - dc_ceiling).abs() < 1e-4,
                    "dc_1_0_1_la{lookahead_frames}: expected recovered output {dc_ceiling}, got {settled_post:.6}"
                );
                assert_eq!(p.lookahead_xfade_left, 0);
            }

            // 0 -> 1 -> 0 on constant 1.0 input.
            {
                let mut disabled = Config {
                    channels: channels as u32,
                    bypass: 0,
                    master: 1.0,
                    limiter: 0,
                    ceiling: dc_ceiling,
                    lookahead_frames,
                    release_ms: 50.0,
                    ..Config::default()
                };
                let mut p = Processor::new(disabled).unwrap();
                let live = p.attach_live_control();

                let warm_frames = 512;
                let mut warm = vec![1.0_f32; warm_frames * channels];
                p.process(&mut warm).unwrap();
                assert!(
                    (warm[(warm_frames - 1) * channels] as f64 - 1.0).abs() < 1e-6,
                    "dc_0_1_0_la{lookahead_frames}: expected dry warmup 1.0"
                );

                let mut enabled = disabled;
                enabled.limiter = 1;
                live.publish(enabled).unwrap();

                let mut mid = vec![1.0_f32; half_xfade * channels];
                p.process(&mut mid).unwrap();
                assert_eq!(p.lookahead_xfade_left, XFADE_FRAMES / 2);
                let mid_last = mid[(half_xfade - 1) * channels] as f64;
                assert!(
                    (mid_last - 0.75).abs() < 1e-4,
                    "dc_0_1_0_la{lookahead_frames}: expected mid-fade output 0.75, got {mid_last:.6}"
                );

                disabled.limiter = 0;
                live.publish(disabled).unwrap();
                let recover_frames = 256;
                let mut recover = vec![1.0_f32; recover_frames * channels];
                p.process(&mut recover).unwrap();

                let boundary_step = (recover[0] as f64 - mid_last).abs();
                assert!(
                    (boundary_step - expected_step).abs() < 1e-4,
                    "dc_0_1_0_la{lookahead_frames}: reversal boundary step {boundary_step:.6} != expected {expected_step:.6} (mid_last={mid_last:.6}, next={:.6})",
                    recover[0]
                );

                let mut stitched = Vec::with_capacity((2 + half_xfade + recover_frames) * channels);
                stitched.extend_from_slice(&warm[(warm_frames - 2) * channels..]);
                stitched.extend_from_slice(&mid);
                stitched.extend_from_slice(&recover);
                for w in stitched
                    .chunks_exact(channels)
                    .collect::<Vec<_>>()
                    .windows(2)
                {
                    let step = (w[1][0] as f64 - w[0][0] as f64).abs();
                    assert!(
                        step <= expected_step + 1e-4,
                        "dc_0_1_0_la{lookahead_frames}: excessive sample step {step:.6} > {expected_step:.6}"
                    );
                }

                let settled_post = recover[(recover_frames - 1) * channels] as f64;
                assert!(
                    (settled_post - 1.0).abs() < 1e-4,
                    "dc_0_1_0_la{lookahead_frames}: expected recovered dry output 1.0, got {settled_post:.6}"
                );
                assert_eq!(p.lookahead_xfade_left, 0);
                assert_eq!(p.envelope, 1.0);
                assert_eq!(p.release_gain, 1.0);
            }

            // 1 -> 0 -> 1 on hot +3 dBFS 1 kHz sine.
            {
                let cfg = Config {
                    channels: channels as u32,
                    bypass: 0,
                    master: 1.0,
                    limiter: 1,
                    ceiling,
                    lookahead_frames,
                    release_ms: 50.0,
                    ..Config::default()
                };
                let mut p = Processor::new(cfg).unwrap();
                let live = p.attach_live_control();

                let warm_frames = 480;
                let mut warm = hot_sine_block(
                    0,
                    warm_frames,
                    channels,
                    1000.0,
                    amp,
                    std::f64::consts::FRAC_PI_2,
                );
                p.process(&mut warm).unwrap();

                let mut disabled = cfg;
                disabled.limiter = 0;
                live.publish(disabled).unwrap();

                let mut mid = hot_sine_block(
                    warm_frames,
                    half_xfade,
                    channels,
                    1000.0,
                    amp,
                    std::f64::consts::FRAC_PI_2,
                );
                p.process(&mut mid).unwrap();
                assert_eq!(p.lookahead_xfade_left, XFADE_FRAMES / 2);
                let mid_prev_step = (mid[(half_xfade - 1) * channels] as f64
                    - mid[(half_xfade - 2) * channels] as f64)
                    .abs();
                let mid_last = mid[(half_xfade - 1) * channels] as f64;

                live.publish(cfg).unwrap();
                let recover_frames = 512;
                let mut recover = hot_sine_block(
                    warm_frames + half_xfade,
                    recover_frames,
                    channels,
                    1000.0,
                    amp,
                    std::f64::consts::FRAC_PI_2,
                );
                p.process(&mut recover).unwrap();

                assert!(mid.iter().all(|x| x.is_finite()));
                assert!(recover.iter().all(|x| x.is_finite()));

                let boundary_step = (recover[0] as f64 - mid_last).abs();
                assert!(
                    (boundary_step - mid_prev_step).abs() < 0.035,
                    "mid_xfade_1_0_1_la{lookahead_frames}: boundary step jump: step={boundary_step:.6}, prev_step={mid_prev_step:.6}"
                );

                let mut stitched = Vec::with_capacity((2 + half_xfade + recover_frames) * channels);
                stitched.extend_from_slice(&warm[(warm_frames - 2) * channels..]);
                stitched.extend_from_slice(&mid);
                stitched.extend_from_slice(&recover);
                let d2 = max_abs_d2_ch0(&stitched, channels);
                assert!(
                    d2 < 0.035,
                    "mid_xfade_1_0_1_la{lookahead_frames}: excessive curvature across reversal (max |d2|={d2:.6})"
                );

                let settled_peak = recover[XFADE_FRAMES as usize * channels..]
                    .iter()
                    .map(|x| (*x as f64).abs())
                    .fold(0.0_f64, f64::max);
                assert!(
                    settled_peak <= ceiling + 1e-4,
                    "mid_xfade_1_0_1_la{lookahead_frames}: settled peak {settled_peak:.6} exceeded ceiling {ceiling}"
                );
                assert_eq!(p.lookahead_xfade_left, 0);
            }

            // 0 -> 1 -> 0 on hot +3 dBFS 1 kHz sine.
            {
                let disabled = Config {
                    channels: channels as u32,
                    bypass: 0,
                    master: 1.0,
                    limiter: 0,
                    ceiling,
                    lookahead_frames,
                    release_ms: 50.0,
                    ..Config::default()
                };
                let mut p = Processor::new(disabled).unwrap();
                let live = p.attach_live_control();

                let warm_frames = 480;
                let mut warm = hot_sine_block(
                    0,
                    warm_frames,
                    channels,
                    1000.0,
                    amp,
                    std::f64::consts::FRAC_PI_2,
                );
                p.process(&mut warm).unwrap();

                let mut enabled = disabled;
                enabled.limiter = 1;
                live.publish(enabled).unwrap();

                let mut mid = hot_sine_block(
                    warm_frames,
                    half_xfade,
                    channels,
                    1000.0,
                    amp,
                    std::f64::consts::FRAC_PI_2,
                );
                p.process(&mut mid).unwrap();
                assert_eq!(p.lookahead_xfade_left, XFADE_FRAMES / 2);
                let mid_prev_step = (mid[(half_xfade - 1) * channels] as f64
                    - mid[(half_xfade - 2) * channels] as f64)
                    .abs();
                let mid_last = mid[(half_xfade - 1) * channels] as f64;

                live.publish(disabled).unwrap();
                let recover_frames = 512;
                let mut recover = hot_sine_block(
                    warm_frames + half_xfade,
                    recover_frames,
                    channels,
                    1000.0,
                    amp,
                    std::f64::consts::FRAC_PI_2,
                );
                p.process(&mut recover).unwrap();

                assert!(mid.iter().all(|x| x.is_finite()));
                assert!(recover.iter().all(|x| x.is_finite()));

                let boundary_step = (recover[0] as f64 - mid_last).abs();
                assert!(
                    (boundary_step - mid_prev_step).abs() < 0.035,
                    "mid_xfade_0_1_0_la{lookahead_frames}: boundary step jump: step={boundary_step:.6}, prev_step={mid_prev_step:.6}"
                );

                let mut stitched = Vec::with_capacity((2 + half_xfade + recover_frames) * channels);
                stitched.extend_from_slice(&warm[(warm_frames - 2) * channels..]);
                stitched.extend_from_slice(&mid);
                stitched.extend_from_slice(&recover);
                let d2 = max_abs_d2_ch0(&stitched, channels);
                assert!(
                    d2 < 0.035,
                    "mid_xfade_0_1_0_la{lookahead_frames}: excessive curvature across reversal (max |d2|={d2:.6})"
                );

                let post_xfade_peak = recover[XFADE_FRAMES as usize * channels..]
                    .iter()
                    .map(|x| (*x as f64).abs())
                    .fold(0.0_f64, f64::max);
                assert!(
                    (post_xfade_peak - amp).abs() < 1e-3,
                    "mid_xfade_0_1_0_la{lookahead_frames}: post-crossfade peak {post_xfade_peak:.6} did not recover unscaled amp {amp:.6}"
                );
                assert_eq!(p.lookahead_xfade_left, 0);
                assert_eq!(p.envelope, 1.0);
                assert_eq!(p.release_gain, 1.0);
            }
        }

        // 750 Hz quadrature sine (270 deg lookahead phase shift) rapid toggle in both directions
        // verifies nonzero lookahead history and old gain retention across reversal.
        for &(initial_limiter, toggled_limiter, label) in &[
            (1_u32, 0_u32, "750hz_mid_xfade_1_0_1"),
            (0_u32, 1_u32, "750hz_mid_xfade_0_1_0"),
        ] {
            let initial_cfg = Config {
                channels: channels as u32,
                bypass: 0,
                master: 1.0,
                limiter: initial_limiter,
                ceiling,
                lookahead_frames: 48,
                release_ms: 50.0,
                ..Config::default()
            };
            let mut p = Processor::new(initial_cfg).unwrap();
            let live = p.attach_live_control();

            let warm_frames = 512;
            let mut warm = hot_sine_block(0, warm_frames, channels, 750.0, amp, 0.0);
            p.process(&mut warm).unwrap();

            let mut toggled_cfg = initial_cfg;
            toggled_cfg.limiter = toggled_limiter;
            live.publish(toggled_cfg).unwrap();

            let half_xfade = (XFADE_FRAMES / 2) as usize;
            let mut mid = hot_sine_block(warm_frames, half_xfade, channels, 750.0, amp, 0.0);
            p.process(&mut mid).unwrap();
            assert_eq!(p.lookahead_xfade_left, XFADE_FRAMES / 2);
            let mid_prev_step = (mid[(half_xfade - 1) * channels] as f64
                - mid[(half_xfade - 2) * channels] as f64)
                .abs();
            let mid_last = mid[(half_xfade - 1) * channels] as f64;

            live.publish(initial_cfg).unwrap();
            let recover_frames = 512;
            let mut recover = hot_sine_block(
                warm_frames + half_xfade,
                recover_frames,
                channels,
                750.0,
                amp,
                0.0,
            );
            p.process(&mut recover).unwrap();

            let boundary_step = (recover[0] as f64 - mid_last).abs();
            assert!(
                (boundary_step - mid_prev_step).abs() < 0.035,
                "{label}: boundary step jump: step={boundary_step:.6}, prev_step={mid_prev_step:.6}"
            );

            let mut stitched = Vec::with_capacity((2 + half_xfade + recover_frames) * channels);
            stitched.extend_from_slice(&warm[(warm_frames - 2) * channels..]);
            stitched.extend_from_slice(&mid);
            stitched.extend_from_slice(&recover);
            let d2 = max_abs_d2_ch0(&stitched, channels);
            assert!(
                d2 < 0.035,
                "{label}: excessive curvature across reversal (max |d2|={d2:.6})"
            );
            assert_eq!(p.lookahead_xfade_left, 0);
        }

        // Disabling a positive-lookahead limiter before pending_valid_frames reaches prev_lookahead
        // must fade in cleanly without ring buffer index underflow.
        {
            let cfg = Config {
                channels: channels as u32,
                bypass: 0,
                master: 1.0,
                limiter: 1,
                ceiling,
                lookahead_frames: 48,
                release_ms: 50.0,
                ..Config::default()
            };
            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            let short_warm = 16; // < lookahead_frames (48)
            let mut warm = hot_sine_block(0, short_warm, channels, 1000.0, amp, 0.0);
            p.process(&mut warm).unwrap();

            let mut disabled = cfg;
            disabled.limiter = 0;
            live.publish(disabled).unwrap();

            let post_frames = 512;
            let mut post = hot_sine_block(short_warm, post_frames, channels, 1000.0, amp, 0.0);
            p.process(&mut post).unwrap();
            assert!(post.iter().all(|x| x.is_finite()));

            let post_xfade_peak = post[XFADE_FRAMES as usize * channels..]
                .iter()
                .map(|x| (*x as f64).abs())
                .fold(0.0_f64, f64::max);
            assert!(
                (post_xfade_peak - amp).abs() < 1e-3,
                "unprimed_disable: post-crossfade peak {post_xfade_peak:.6} did not recover unscaled amp {amp:.6}"
            );
            assert_eq!(p.lookahead_xfade_left, 0);
        }
    }

    #[test]
    fn live_bypass_exit_and_mid_crossfade_toggle_stay_smooth_and_ceiling_compliant_on_hot_1khz() {
        let amp = 10f64.powf(3.0 / 20.0); // +3 dBFS
        let ceiling = 0.99_f64;
        let channels = 2_usize;

        // Full bypass: 1 -> 0 on +3 dBFS 1 kHz (peak and zero-crossing phases).
        for (label, phase_rad) in [
            ("bypass_exit_peak", std::f64::consts::FRAC_PI_2),
            ("bypass_exit_zero", 0.0_f64),
        ] {
            let cfg = Config {
                channels: channels as u32,
                bypass: 1,
                master: 1.0,
                limiter: 1,
                ceiling,
                lookahead_frames: 48,
                release_ms: 50.0,
                ..Config::default()
            };
            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            let warm_frames = 480;
            let mut warm = hot_sine_block(0, warm_frames, channels, 1000.0, amp, phase_rad);
            let expected_dry = warm.clone();
            p.process(&mut warm).unwrap();
            assert_eq!(
                warm, expected_dry,
                "{label}: full bypass must stay bit-exact"
            );
            let pre_last = warm[(warm_frames - 1) * channels] as f64;

            let mut active = cfg;
            active.bypass = 0;
            live.publish(active).unwrap();

            let post_frames = 512;
            let mut post =
                hot_sine_block(warm_frames, post_frames, channels, 1000.0, amp, phase_rad);
            p.process(&mut post).unwrap();

            let expected_natural_step = (amp
                * (2.0 * std::f64::consts::PI * 1000.0 * warm_frames as f64 / 48_000.0
                    + phase_rad)
                    .sin()
                - pre_last)
                .abs();
            let frame0_step = (post[0] as f64 - pre_last).abs();
            assert!(
                (frame0_step - expected_natural_step).abs() < 0.01,
                "{label}: frame-0 snap too large: step={frame0_step:.6}, natural={expected_natural_step:.6}"
            );

            let mut stitched = Vec::with_capacity((2 + post_frames) * channels);
            stitched.extend_from_slice(&warm[(warm_frames - 2) * channels..]);
            stitched.extend_from_slice(&post);
            let d2 = max_abs_d2_ch0(&stitched, channels);
            assert!(
                d2 < 0.035,
                "{label}: excessive curvature across full bypass exit (max |d2|={d2:.6})"
            );

            let post_xfade_peak = post[XFADE_FRAMES as usize * channels..]
                .iter()
                .map(|x| (*x as f64).abs())
                .fold(0.0_f64, f64::max);
            assert!(
                post_xfade_peak <= ceiling + 1e-4,
                "{label}: post-crossfade peak {post_xfade_peak:.6} exceeded ceiling {ceiling}"
            );
            assert_eq!(p.bypass_mix, 0.0);
        }

        // Mid-crossfade bypass: 0 -> 1 -> 0 toggle on +3 dBFS 1 kHz.
        {
            let cfg = Config {
                channels: channels as u32,
                bypass: 0,
                master: 1.0,
                limiter: 1,
                ceiling,
                lookahead_frames: 48,
                release_ms: 50.0,
                ..Config::default()
            };
            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            let warm_frames = 480;
            let mut warm = hot_sine_block(
                0,
                warm_frames,
                channels,
                1000.0,
                amp,
                std::f64::consts::FRAC_PI_2,
            );
            p.process(&mut warm).unwrap();

            // Enter bypass for half of XFADE_FRAMES (128 frames), then toggle back to active.
            let mut bypassed = cfg;
            bypassed.bypass = 1;
            live.publish(bypassed).unwrap();

            let half_xfade = (XFADE_FRAMES / 2) as usize;
            let mut mid = hot_sine_block(
                warm_frames,
                half_xfade,
                channels,
                1000.0,
                amp,
                std::f64::consts::FRAC_PI_2,
            );
            p.process(&mut mid).unwrap();
            assert!(
                p.bypass_mix > 0.0 && p.bypass_mix < 1.0,
                "expected mid-crossfade bypass_mix, got {}",
                p.bypass_mix
            );

            live.publish(cfg).unwrap();
            let recover_frames = 512;
            let mut recover = hot_sine_block(
                warm_frames + half_xfade,
                recover_frames,
                channels,
                1000.0,
                amp,
                std::f64::consts::FRAC_PI_2,
            );
            p.process(&mut recover).unwrap();

            let mut stitched = Vec::with_capacity((2 + half_xfade + recover_frames) * channels);
            stitched.extend_from_slice(&warm[(warm_frames - 2) * channels..]);
            stitched.extend_from_slice(&mid);
            stitched.extend_from_slice(&recover);
            let d2 = max_abs_d2_ch0(&stitched, channels);
            assert!(
                d2 < 0.035,
                "mid_crossfade_bypass_toggle: excessive curvature (max |d2|={d2:.6})"
            );

            let settled_peak = recover[XFADE_FRAMES as usize * channels..]
                .iter()
                .map(|x| (*x as f64).abs())
                .fold(0.0_f64, f64::max);
            assert!(
                settled_peak <= ceiling + 1e-4,
                "mid_crossfade_bypass_toggle: settled peak {settled_peak:.6} exceeded ceiling {ceiling}"
            );
            assert_eq!(p.bypass_mix, 0.0);
            assert_eq!(p.lookahead_xfade_left, 0);
        }
    }

    #[test]
    fn live_lookahead_crossfade_clamps_old_tap_to_ceiling_on_hot_transients() {
        let ceiling = 0.99_f64;
        let max_allowed = ceiling as f32 + 1e-6;
        let transitions = [(0, 48), (48, 96), (48, 240), (48, 480), (48, 0)];
        // +6 dBFS (~2.0) and +12 dBFS (~4.0)
        let amplitudes = [2.0_f32, 4.0_f32];

        for &(from_la, to_la) in &transitions {
            for &amp in &amplitudes {
                // Case A: transient arrives right after the live lookahead switch
                // while the 256-frame lookahead crossfade is active.
                let cfg = Config {
                    channels: 2,
                    bypass: 0,
                    master: 1.0,
                    limiter: 1,
                    ceiling,
                    release_ms: 50.0,
                    lookahead_frames: from_la,
                    ..Config::default()
                };
                let mut p = Processor::new(cfg).unwrap();
                let live = p.attach_live_control();

                // Warm enough frames so pending_valid_frames >= max(from_la, to_la)
                // and la_xfade_active starts immediately upon switch.
                let mut warmup = vec![0.1_f32; 600 * 2];
                p.process(&mut warmup).unwrap();

                let mut next = cfg;
                next.lookahead_frames = to_la;
                live.publish(next).unwrap();

                let mut burst = vec![0.0_f32; 512 * 2];
                for f in 16..272 {
                    burst[f * 2] = amp;
                    burst[f * 2 + 1] = -amp;
                }
                p.process(&mut burst).unwrap();

                let peak_a = burst.iter().copied().fold(0.0_f32, |m, s| {
                    assert!(
                        s.is_finite(),
                        "non-finite sample on {from_la}->{to_la} amp={amp}"
                    );
                    m.max(s.abs())
                });
                assert!(
                    peak_a <= max_allowed,
                    "Case A ceiling overshoot on {from_la}->{to_la} amp={amp}: peak={peak_a} > ceiling={ceiling}"
                );

                // Case B: transient is already in the pending ring before the switch,
                // followed by silence so the new tap sees silence while the old tap outputs the transient.
                let mut p2 = Processor::new(cfg).unwrap();
                let live2 = p2.attach_live_control();

                let mut pre = vec![0.0_f32; 600 * 2];
                for f in 560..584 {
                    pre[f * 2] = amp;
                    pre[f * 2 + 1] = -amp;
                }
                p2.process(&mut pre).unwrap();

                live2.publish(next).unwrap();

                let mut post = vec![0.0_f32; 512 * 2];
                p2.process(&mut post).unwrap();

                let peak_b = post.iter().copied().fold(0.0_f32, |m, s| {
                    assert!(
                        s.is_finite(),
                        "non-finite sample on {from_la}->{to_la} amp={amp}"
                    );
                    m.max(s.abs())
                });
                assert!(
                    peak_b <= max_allowed,
                    "Case B ceiling overshoot on {from_la}->{to_la} amp={amp}: peak={peak_b} > ceiling={ceiling}"
                );
            }
        }
    }

    #[test]
    fn live_lookahead_decrease_with_unprimed_old_tap_stays_within_ceiling() {
        let ceiling = 0.99_f64;
        let max_allowed = ceiling as f32 + 1e-6;
        let cfg = Config {
            channels: 2,
            bypass: 0,
            master: 1.0,
            limiter: 1,
            ceiling,
            release_ms: 50.0,
            lookahead_frames: 480,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        // Only 100 valid frames: new lookahead (48) is primed, old lookahead (480) is not.
        let mut warmup = vec![0.5_f32; 100 * 2];
        p.process(&mut warmup).unwrap();
        assert_eq!(p.pending_valid_frames, 100);

        let mut next = cfg;
        next.lookahead_frames = 48;
        live.publish(next).unwrap();

        let mut burst = vec![4.0_f32; 512 * 2];
        p.process(&mut burst).unwrap();
        let peak = burst.iter().copied().fold(0.0_f32, |m, s| {
            assert!(s.is_finite());
            m.max(s.abs())
        });
        assert!(
            peak <= max_allowed,
            "unprimed old-tap decrease exceeded ceiling: peak={peak} > ceiling={ceiling}"
        );
    }

    #[test]
    fn true_peak_taps_f32_match_f64_and_preserve_symmetry() {
        for p in 0..3 {
            for i in 0..TRUE_PEAK_TAPS_PER_PHASE {
                assert_eq!(TRUE_PEAK_TAPS_F32[p][i], TRUE_PEAK_TAPS[p][i] as f32);
            }
        }
        for i in 0..TRUE_PEAK_TAPS_PER_PHASE / 2 {
            assert_eq!(
                TRUE_PEAK_TAPS_F32[1][i],
                TRUE_PEAK_TAPS_F32[1][TRUE_PEAK_TAPS_PER_PHASE - 1 - i]
            );
        }
        for i in 0..TRUE_PEAK_TAPS_PER_PHASE {
            assert_eq!(
                TRUE_PEAK_TAPS_F32[2][i],
                TRUE_PEAK_TAPS_F32[0][TRUE_PEAK_TAPS_PER_PHASE - 1 - i]
            );
        }
    }

    #[test]
    fn true_peak_4x_soa_matches_f64_reference_across_12_and_32_channels() {
        for channels in [1_usize, 2, 12, 32] {
            let frames = 2048_usize;
            let mut ref_hist = vec![[0.0_f64; TRUE_PEAK_TAPS_PER_PHASE]; channels];
            let mut soa_hist = vec![0.0_f32; channels * TRUE_PEAK_RING_SLOTS];
            let mut write_pos = 0_usize;
            let mut silent_frames = TRUE_PEAK_TAPS_PER_PHASE;
            let mut wide_frames = 0_usize;
            let mut frame = vec![0.0_f32; channels];
            let mut max_abs_diff = 0.0_f64;

            for n in 0..frames {
                for (ch, slot) in frame.iter_mut().enumerate() {
                    // Mix of 12 kHz intersample-peak cosine, mid-band sine, and periodic transients
                    // with different per-channel phases and amplitudes.
                    let phase = ch as f64 * 0.37;
                    let s = if (n + ch * 17) % 256 == 50 {
                        1.45 * if ch % 2 == 0 { 1.0 } else { -1.0 }
                    } else if (300..360).contains(&n) {
                        0.0
                    } else {
                        0.75 * (std::f64::consts::FRAC_PI_2 * n as f64 + phase).cos()
                            + 0.35
                                * (std::f64::consts::TAU * 1730.0 * n as f64 / 48_000.0 + phase)
                                    .sin()
                    };
                    *slot = s as f32;
                }

                let mut ref_peak = 0.0_f64;
                for ch in 0..channels {
                    ref_peak =
                        ref_peak.max(true_peak_4x_sample(&mut ref_hist[ch], frame[ch] as f64));
                }
                let soa_peak = true_peak_4x_frame(
                    &mut soa_hist,
                    &mut write_pos,
                    &mut silent_frames,
                    &mut wide_frames,
                    &frame,
                );
                max_abs_diff = max_abs_diff.max((soa_peak - ref_peak).abs());
            }

            assert!(
                max_abs_diff <= 1e-6,
                "channels={channels}: SoA true-peak max diff {max_abs_diff:.3e} exceeded 1e-6"
            );
        }
    }

    #[test]
    fn true_peak_4x_soa_handles_silence_to_impulse_and_tail_decay_transitions() {
        let channels = 12_usize;
        let mut ref_hist = vec![[0.0_f64; TRUE_PEAK_TAPS_PER_PHASE]; channels];
        let mut soa_hist = vec![0.0_f32; channels * TRUE_PEAK_RING_SLOTS];
        let mut write_pos = 0_usize;
        let mut silent_frames = TRUE_PEAK_TAPS_PER_PHASE;
        let mut wide_frames = 0_usize;
        let mut frame = vec![0.0_f32; channels];
        let mut max_abs_diff = 0.0_f64;

        // 1. Sustained leading silence (fast-path).
        for _ in 0..48 {
            frame.fill(0.0);
            let mut ref_peak = 0.0_f64;
            for hist in &mut ref_hist {
                ref_peak = ref_peak.max(true_peak_4x_sample(hist, 0.0));
            }
            let soa_peak = true_peak_4x_frame(
                &mut soa_hist,
                &mut write_pos,
                &mut silent_frames,
                &mut wide_frames,
                &frame,
            );
            assert_eq!(ref_peak, 0.0);
            assert_eq!(soa_peak, 0.0);
            assert_eq!(silent_frames, TRUE_PEAK_TAPS_PER_PHASE);
            assert_eq!(wide_frames, 0);
        }

        // 2. Single-channel impulse after sustained silence, followed by silence tail and
        //    a second impulse on a different channel after re-entering sustained silence.
        for n in 0..96_usize {
            frame.fill(0.0);
            if n == 0 {
                frame[7] = 1.25;
            } else if n == 40 {
                frame[11] = -1.5;
            }
            let mut ref_peak = 0.0_f64;
            for (hist, &sample) in ref_hist.iter_mut().zip(&frame) {
                ref_peak = ref_peak.max(true_peak_4x_sample(hist, sample as f64));
            }
            let soa_peak = true_peak_4x_frame(
                &mut soa_hist,
                &mut write_pos,
                &mut silent_frames,
                &mut wide_frames,
                &frame,
            );
            max_abs_diff = max_abs_diff.max((soa_peak - ref_peak).abs());

            if n == 0 {
                assert_eq!(silent_frames, 0);
                assert!(
                    soa_peak > 0.0,
                    "first impulse after silence must be detected"
                );
            }
            if n == 12 {
                assert_eq!(silent_frames, TRUE_PEAK_TAPS_PER_PHASE);
                assert_eq!(soa_peak, 0.0);
            }
            if n == 40 {
                assert_eq!(silent_frames, 0);
                assert!(
                    soa_peak > 0.0,
                    "second impulse after silence must be detected"
                );
            }
        }

        assert!(
            max_abs_diff <= 1e-6,
            "silence-to-impulse max diff {max_abs_diff:.3e} exceeded 1e-6"
        );
    }

    #[test]
    fn true_peak_4x_soa_resets_ring_and_silence_state_across_live_config_transitions() {
        let cfg = Config {
            channels: 12,
            bypass: 0,
            master: 1.0,
            limiter: 1,
            ceiling: 0.9,
            lookahead_frames: 48,
            release_ms: 50.0,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        // Feed active 12 kHz signal to populate tp_history and advance tp_write_pos.
        let mut active = vec![0.0_f32; 256 * 12];
        for n in 0..256 {
            let s = (1.2 * (std::f64::consts::FRAC_PI_2 * n as f64 + 0.5).cos()) as f32;
            for ch in 0..12 {
                active[n * 12 + ch] = s;
            }
        }
        p.process(&mut active).unwrap();
        assert_eq!(p.tp_silent_frames, 0);

        // Disable limiter (triggers prime_limiter_state_from_pending with limiter_active = false),
        // resetting tp_history, tp_write_pos, and tp_silent_frames.
        let mut off = cfg;
        off.limiter = 0;
        live.publish(off).unwrap();
        let mut quiet = vec![0.0_f32; 64 * 12];
        p.process(&mut quiet).unwrap();
        assert_eq!(p.tp_write_pos, 0);
        assert_eq!(p.tp_silent_frames, TRUE_PEAK_TAPS_PER_PHASE);
        assert_eq!(p.tp_wide_frames, 0);
        assert!(p.tp_history.iter().all(|&s| s == 0.0));

        // Re-enable limiter, let the 256-frame enable crossfade finish on silence, then send
        // a hot impulse; it must be caught cleanly after sustained silence and limited to ceiling.
        live.publish(cfg).unwrap();
        let mut settle = vec![0.0_f32; XFADE_FRAMES as usize * 12];
        p.process(&mut settle).unwrap();
        assert_eq!(p.tp_silent_frames, TRUE_PEAK_TAPS_PER_PHASE);

        let mut impulse = vec![0.0_f32; 128 * 12];
        impulse[10 * 12 + 3] = 2.0;
        p.process(&mut impulse).unwrap();
        let max_out = impulse.iter().copied().fold(0.0_f32, |m, s| m.max(s.abs()));
        assert!(
            max_out <= cfg.ceiling as f32 + 1e-4,
            "impulse after live reset exceeded ceiling: {max_out}"
        );
        assert!(
            max_out > 0.1,
            "impulse after live reset was unexpectedly attenuated to {max_out}"
        );
    }

    #[test]
    fn true_peak_4x_extreme_finite_inputs_avoid_f32_overflow_repro() {
        let cfg = Config {
            channels: 1,
            bypass: 0,
            master: 1.0,
            limiter: 1,
            lookahead_frames: 6,
            ceiling: 0.99,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let mut samples = vec![0.0_f32; 1024];
        let extreme = 0.75 * f32::MAX;
        samples[64] = extreme;
        samples[65] = extreme;

        // Verify frame-by-frame true-peak detection matches the f64 reference across the block.
        let mut ref_hist = [0.0_f64; TRUE_PEAK_TAPS_PER_PHASE];
        let mut soa_hist = vec![0.0_f32; TRUE_PEAK_RING_SLOTS];
        let mut write_pos = 0_usize;
        let mut silent_frames = TRUE_PEAK_TAPS_PER_PHASE;
        let mut wide_frames = 0_usize;
        let mut peak_at_70 = 0.0_f64;
        for (idx, &sample) in samples.iter().enumerate() {
            let ref_peak = true_peak_4x_sample(&mut ref_hist, sample as f64);
            let soa_peak = true_peak_4x_frame(
                &mut soa_hist,
                &mut write_pos,
                &mut silent_frames,
                &mut wide_frames,
                &[sample],
            );
            assert!(
                soa_peak.is_finite(),
                "frame {idx}: true peak overflowed to {soa_peak}"
            );
            assert_eq!(
                soa_peak, ref_peak,
                "frame {idx}: guarded f64 path diverged from reference"
            );
            if idx == 70 {
                peak_at_70 = soa_peak;
            }
        }
        assert!(
            peak_at_70.is_finite() && (peak_at_70 - 3.1854839e38).abs() < 1e33,
            "unexpected finite peak at frame 70: {peak_at_70:e}"
        );
        assert_eq!(wide_frames, 0);

        // Verify full Processor output matches the finite reference (~0.7931608 at output[70]).
        p.process(&mut samples).unwrap();
        assert!(samples.iter().all(|s| s.is_finite()));
        assert!(
            (samples[70] - 0.7931608_f32).abs() < 1e-6,
            "output[70] expected ~0.7931608, got {}",
            samples[70]
        );
        assert!(
            (samples[71] - 0.99_f32).abs() < 1e-6,
            "output[71] expected ~0.99, got {}",
            samples[71]
        );
    }

    #[test]
    fn live_eq_update_during_unfinished_crossfade_coalesces_without_step_jump() {
        let mut cfg = Config {
            channels: 2,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_preamp_db: 0.0,
            ..Config::default()
        };
        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        let mut warmup = vec![0.5_f32; 64 * 2];
        p.process(&mut warmup).unwrap();
        assert!(warmup.iter().all(|&s| (s - 0.5).abs() < 1e-6));

        // Change preamp from 0 dB to -24 dB, then reverse back to 0 dB after 64 frames
        // (while the 256-frame crossfade is still in progress).
        cfg.eq_preamp_db = -24.0;
        live.publish(cfg).unwrap();
        let mut part1 = vec![0.5_f32; 64 * 2];
        p.process(&mut part1).unwrap();

        cfg.eq_preamp_db = 0.0;
        live.publish(cfg).unwrap();
        let mut part2 = vec![0.5_f32; 512 * 2];
        p.process(&mut part2).unwrap();

        let mut combined = Vec::with_capacity((64 + 512) * 2);
        combined.extend_from_slice(&part1);
        combined.extend_from_slice(&part2);

        let mut max_step = 0.0_f32;
        for f in 1..(64 + 512) {
            for ch in 0..2 {
                max_step = max_step.max((combined[f * 2 + ch] - combined[(f - 1) * 2 + ch]).abs());
            }
        }
        // Previously jumped from ~0.382887 to ~0.033378 (step ~0.3495) in a single sample.
        // Coalescing bounds single-sample step to <= (0.5 - 0.0315) / 256 (~0.00183).
        assert!(
            max_step < 0.0025,
            "mid-crossfade EQ update produced a discontinuity: max_step={max_step}"
        );
        assert!((part2[511 * 2] - 0.5).abs() < 1e-5, "{}", part2[511 * 2]);
        assert!(
            (part2[511 * 2 + 1] - 0.5).abs() < 1e-5,
            "{}",
            part2[511 * 2 + 1]
        );
        assert!(p.is_settled());
    }

    #[test]
    fn eq_filter_tail_drains_bounded_impulse_response_with_zero_delay_and_lookahead() {
        let mut cfg = Config {
            channels: 2,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_global_count: 1,
            ..Config::default()
        };
        cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_LP,
            frequency_hz: 1000.0,
            gain_db: 0.0,
            q: 0.707,
        };
        assert_eq!(cfg.eq_tail_frames(), 152);

        let mut p = Processor::new(cfg).unwrap();
        // Last-frame impulse on channel 0.
        let mut input = vec![0.0_f32; 16 * 2];
        input[15 * 2] = 1.0;
        p.process(&mut input).unwrap();
        assert!(
            (input[15 * 2] - 0.003916).abs() < 1e-4,
            "unexpected last-frame LP impulse output: {}",
            input[15 * 2]
        );

        p.finish();
        let mut tail = vec![0.0_f32; 256 * 2];
        let drained = p.drain(&mut tail).unwrap();
        assert_eq!(drained, 152);
        assert_eq!(p.drain(&mut tail).unwrap(), 0);

        let peak_64 = (0..64).fold(0.0_f32, |m, f| m.max(tail[f * 2].abs()));
        assert!(
            (peak_64 - 0.059527).abs() < 1e-4,
            "expected ~0.059527 peak over first 64 tail frames, got {peak_64}"
        );
        // Impulse tail decays well below -100 dB by the end of the 152-frame drain.
        assert!(
            tail[(drained - 1) * 2].abs() < 1e-5,
            "tail did not decay: {}",
            tail[(drained - 1) * 2]
        );

        // Extreme low-frequency high-Q filter is bounded to MAX_EQ_TAIL_FRAMES (96000).
        cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_LP,
            frequency_hz: 20.0,
            gain_db: 0.0,
            q: 30.0,
        };
        assert_eq!(cfg.eq_tail_frames(), MAX_EQ_TAIL_FRAMES);

        // Bypassed config has zero EQ tail.
        cfg.bypass = 1;
        assert_eq!(cfg.eq_tail_frames(), 0);
    }

    #[test]
    fn eq_live_crossfade_to_off_drains_outgoing_bank_tail() {
        let mut cfg = Config {
            channels: 1,
            sample_rate: 48000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_global_count: 1,
            ..Config::default()
        };
        cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_LP,
            frequency_hz: 1000.0,
            gain_db: 0.0,
            q: 0.707,
        };

        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        let mut warmup = vec![0.0_f32; 512];
        p.process(&mut warmup).unwrap();

        let mut off_cfg = cfg;
        off_cfg.eq_enabled = 0;
        live.publish(off_cfg).unwrap();

        let mut one_zero = [0.0_f32; 1];
        p.process(&mut one_zero).unwrap();
        let mut impulse = [1.0_f32; 1];
        p.process(&mut impulse).unwrap();

        p.finish();
        let mut tail = vec![0.0_f32; 512];
        let drained = p.drain(&mut tail).unwrap();
        assert_eq!(drained, 152);
        assert_eq!(p.drain(&mut tail).unwrap(), 0);

        let peak_64 = (0..64).fold(0.0_f32, |m, f| m.max(tail[f].abs()));
        assert!(
            (peak_64 - 0.057171836).abs() < 1e-4,
            "expected ~0.057171836 peak over first 64 drained frames, got {peak_64}"
        );
        assert!(
            tail[drained - 1].abs() < 1e-5,
            "crossfade tail did not decay: {}",
            tail[drained - 1]
        );
    }

    #[test]
    fn true_peak_4x_preserves_finite_f64_path_across_entire_delayed_history_window() {
        // Test delayed history across all separations (1..=11 frames), including both
        // trailing silence and trailing ordinary-magnitude samples, plus extreme alternating
        // signs that would overflow f32 accumulators (> f32::MAX) or produce inf - inf = NaN.
        let channels = 4_usize;
        let mut ref_hist = vec![[0.0_f64; TRUE_PEAK_TAPS_PER_PHASE]; channels];
        let mut soa_hist = vec![0.0_f32; channels * TRUE_PEAK_RING_SLOTS];
        let mut write_pos = 0_usize;
        let mut silent_frames = TRUE_PEAK_TAPS_PER_PHASE;
        let mut wide_frames = 0_usize;
        let mut frame = vec![0.0_f32; channels];

        let total_frames = 128_usize;
        for n in 0..total_frames {
            frame.fill(0.0);
            // Channel 0: two 0.75 * f32::MAX samples separated by 11 frames (window[0] & window[11]).
            if n == 5 || n == 16 {
                frame[0] = 0.75 * f32::MAX;
            } else if (6..=15).contains(&n) {
                // Ordinary-magnitude non-silent samples between the two extreme frames.
                frame[0] = 0.25;
            }
            // Channel 1: full 12-frame burst of 0.9 * f32::MAX (f64 peak exceeds f32::MAX).
            if (40..52).contains(&n) {
                frame[1] = if n % 2 == 0 {
                    0.9 * f32::MAX
                } else {
                    -0.9 * f32::MAX
                };
            }
            // Channel 2: 0.75 * f32::MAX at k=4 and k=5 pairs (opposite tap signs -> inf - inf = NaN in f32).
            if (70..=73).contains(&n) {
                frame[2] = 0.75 * f32::MAX;
            }
            // Channel 3: ordinary signal after all extremes have aged out (frames >= 90).
            if n >= 90 {
                frame[3] = 0.5 * (n as f32 * 0.3).sin();
            }

            let mut ref_peak = 0.0_f64;
            for ch in 0..channels {
                ref_peak = ref_peak.max(true_peak_4x_sample(&mut ref_hist[ch], frame[ch] as f64));
            }
            let soa_peak = true_peak_4x_frame(
                &mut soa_hist,
                &mut write_pos,
                &mut silent_frames,
                &mut wide_frames,
                &frame,
            );

            assert!(
                soa_peak.is_finite(),
                "frame {n}: true peak overflowed to {soa_peak} (ref={ref_peak:e})"
            );
            if n < 85 {
                // Whenever any extreme sample is inside the 12-frame history window,
                // the guarded f64 path must match the reference exactly.
                if wide_frames > 0 {
                    assert_eq!(
                        soa_peak, ref_peak,
                        "frame {n}: guarded f64 path diverged from reference"
                    );
                }
            } else {
                // Once all extreme samples have exited the 12-frame window, wide_frames returns to 0
                // and ordinary inputs resume the f32 fast path within 1e-6.
                assert_eq!(
                    wide_frames, 0,
                    "frame {n}: wide_frames should be 0 after extreme history aged out"
                );
                assert!(
                    (soa_peak - ref_peak).abs() <= 1e-6,
                    "frame {n}: f32 fast path diff {} exceeded 1e-6",
                    (soa_peak - ref_peak).abs()
                );
            }
        }
    }

    #[test]
    fn eq_queued_off_during_live_crossfade_drains_contributing_banks_bounded() {
        let mut cfg = Config {
            channels: 1,
            sample_rate: 48000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_global_count: 1,
            ..Config::default()
        };
        cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_LP,
            frequency_hz: 1000.0,
            gain_db: 0.0,
            q: 0.707,
        };

        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        let mut warmup = vec![0.0_f32; 512];
        p.process(&mut warmup).unwrap();

        let mut lp2k = cfg;
        lp2k.eq_global_bands[0].frequency_hz = 2000.0;
        live.publish(lp2k).unwrap();
        let mut mid = vec![0.0_f32; 64];
        p.process(&mut mid).unwrap();

        let mut off_cfg = lp2k;
        off_cfg.eq_enabled = 0;
        live.publish(off_cfg).unwrap();

        let mut one_zero = [0.0_f32; 1];
        p.process(&mut one_zero).unwrap();
        let mut impulse = [1.0_f32; 1];
        p.process(&mut impulse).unwrap();

        p.finish();
        let mut tail = vec![0.0_f32; 512];
        let drained = p.drain(&mut tail).unwrap();
        assert_eq!(drained, 152);
        assert_eq!(p.drain(&mut tail).unwrap(), 0);

        let peak_64 = (0..64).fold(0.0_f32, |m, f| m.max(tail[f].abs()));
        assert!(
            (peak_64 - 0.07096669).abs() < 1e-4,
            "expected ~0.07096669 peak over first 64 drained frames, got {peak_64}"
        );
        assert!(
            tail[drained - 1].abs() < 1e-5,
            "queued crossfade tail did not decay: {}",
            tail[drained - 1]
        );

        // Verify transition drain remains bounded by MAX_EQ_TAIL_FRAMES for long-tail filters.
        let mut long_cfg = cfg;
        long_cfg.eq_global_bands[0].frequency_hz = 20.0;
        long_cfg.eq_global_bands[0].q = 30.0;
        let mut p_long = Processor::new(long_cfg).unwrap();
        let live_long = p_long.attach_live_control();
        let mut w = vec![0.0_f32; 16];
        p_long.process(&mut w).unwrap();
        let mut long_off = long_cfg;
        long_off.eq_enabled = 0;
        live_long.publish(long_off).unwrap();
        let mut imp = [0.0_f32, 1.0_f32];
        p_long.process(&mut imp).unwrap();
        p_long.finish();
        let mut drain_buf = vec![0.0_f32; MAX_EQ_TAIL_FRAMES as usize + 64];
        let long_drained = p_long.drain(&mut drain_buf).unwrap();
        assert!(long_drained > 0 && long_drained <= MAX_EQ_TAIL_FRAMES as usize);
        assert_eq!(long_drained, (XFADE_FRAMES - 2 - 1) as usize);
    }

    #[test]
    fn eq_resonant_low_frequency_drains_below_minus_60_dbfs() {
        let mut cfg = Config {
            channels: 1,
            sample_rate: 48000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_global_count: 1,
            ..Config::default()
        };
        cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_LP,
            frequency_hz: 30.0,
            gain_db: 0.0,
            q: 10.0,
        };
        let expected_tail = cfg.eq_tail_frames();
        assert!(
            expected_tail > 4800 && expected_tail < MAX_EQ_TAIL_FRAMES,
            "expected resonant 30 Hz Q=10 LP tail between 4800 and MAX_EQ_TAIL_FRAMES, got {expected_tail}"
        );

        let mut p = Processor::new(cfg).unwrap();
        let mut burst = vec![0.0_f32; 1600];
        for (i, sample) in burst.iter_mut().enumerate() {
            let t = i as f64 / 48000.0;
            *sample = (2.0 * std::f64::consts::PI * 30.0 * t).sin() as f32 * 0.5;
        }
        p.process(&mut burst).unwrap();
        p.finish();

        let mut tail = vec![0.0_f32; expected_tail as usize + 64];
        let drained = p.drain(&mut tail).unwrap();
        assert_eq!(drained, expected_tail as usize);
        assert_eq!(p.drain(&mut tail).unwrap(), 0);

        let peak_at_old_cap = tail[4800..5056]
            .iter()
            .fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(
            peak_at_old_cap > 1e-3,
            "expected resonant ringing above -60 dBFS at old 4800-frame cap, got {peak_at_old_cap}"
        );

        let final_peak = tail[drained - 256..drained]
            .iter()
            .fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(
            final_peak > 0.0 && final_peak < 1e-3,
            "expected resonant 30 Hz Q=10 tail to remain nonzero yet decay below -60 dBFS, got {final_peak}"
        );
        assert!(
            tail[drained - 1] != 0.0,
            "expected final drained sample to be nonzero"
        );
    }

    #[test]
    fn eq_queued_resonant_pending_config_does_not_drain_silent_unprimed_tail() {
        let mut cfg = Config {
            channels: 1,
            sample_rate: 48000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_global_count: 1,
            ..Config::default()
        };
        cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_LP,
            frequency_hz: 1000.0,
            gain_db: 0.0,
            q: 0.707,
        };
        let lp1k_tail = cfg.eq_tail_frames() as usize;

        let mut lp2k = cfg;
        lp2k.eq_global_bands[0].frequency_hz = 2000.0;
        let lp2k_tail = lp2k.eq_tail_frames() as usize;

        let mut resonant = lp2k;
        resonant.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_LP,
            frequency_hz: 30.0,
            gain_db: 0.0,
            q: 10.0,
        };
        let resonant_tail = resonant.eq_tail_frames() as usize;
        assert!(resonant_tail > 4800 && resonant_tail < MAX_EQ_TAIL_FRAMES as usize);

        // 1) Resonant 30 Hz/Q10 config queued as pending during an in-flight crossfade has
        // processed zero input and must not add ~1.48 s of silent drain.
        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();
        let mut warmup = vec![0.0_f32; 64];
        p.process(&mut warmup).unwrap();
        live.publish(lp2k).unwrap();
        let mut mid = vec![0.0_f32; 64];
        p.process(&mut mid).unwrap();
        live.publish(resonant).unwrap();
        let mut one_zero = [0.0_f32; 1];
        p.process(&mut one_zero).unwrap();
        let mut impulse = [1.0_f32; 1];
        p.process(&mut impulse).unwrap();

        p.finish();
        let mut tail = vec![0.0_f32; lp1k_tail + 64];
        let drained = p.drain(&mut tail).unwrap();
        assert_eq!(drained, lp1k_tail);
        assert_eq!(p.drain(&mut tail).unwrap(), 0);
        assert!(
            tail[drained - 1].abs() > 0.0 && tail[drained - 1].abs() < 1e-5,
            "expected final drained sample to be nonzero and decayed, got {}",
            tail[drained - 1]
        );

        // 2) Resonant pending bank promoted at the very end of finish_frame() before
        // processing any input also has no history and must not add silent drain.
        let mut p_boundary = Processor::new(cfg).unwrap();
        let live_boundary = p_boundary.attach_live_control();
        let mut w = vec![0.0_f32; 16];
        p_boundary.process(&mut w).unwrap();
        live_boundary.publish(lp2k).unwrap();
        let mut first_half = vec![0.0_f32; 64];
        p_boundary.process(&mut first_half).unwrap();
        live_boundary.publish(resonant).unwrap();
        let mut rest = vec![0.0_f32; (XFADE_FRAMES - 64) as usize];
        *rest.last_mut().unwrap() = 1.0;
        p_boundary.process(&mut rest).unwrap();

        p_boundary.finish();
        let mut boundary_tail = vec![0.0_f32; lp2k_tail + 64];
        let boundary_drained = p_boundary.drain(&mut boundary_tail).unwrap();
        assert_eq!(boundary_drained, lp2k_tail);
        assert_eq!(p_boundary.drain(&mut boundary_tail).unwrap(), 0);
        assert!(
            boundary_tail[boundary_drained - 1].abs() > 0.0
                && boundary_tail[boundary_drained - 1].abs() < 1e-5,
            "expected final boundary drained sample to be nonzero and decayed, got {}",
            boundary_tail[boundary_drained - 1]
        );

        // 3) Once a promoted resonant bank processes real input, its full tail drains.
        let mut p_primed = Processor::new(cfg).unwrap();
        let live_primed = p_primed.attach_live_control();
        let mut wp = vec![0.0_f32; 16];
        p_primed.process(&mut wp).unwrap();
        live_primed.publish(lp2k).unwrap();
        let mut fh = vec![0.0_f32; 64];
        p_primed.process(&mut fh).unwrap();
        live_primed.publish(resonant).unwrap();
        let mut finish_first = vec![0.0_f32; (XFADE_FRAMES - 64) as usize];
        p_primed.process(&mut finish_first).unwrap();
        let mut excite = [1.0_f32; 1];
        p_primed.process(&mut excite).unwrap();

        p_primed.finish();
        let mut primed_tail = vec![0.0_f32; resonant_tail + 64];
        let primed_drained = p_primed.drain(&mut primed_tail).unwrap();
        assert_eq!(primed_drained, resonant_tail);
        assert_eq!(p_primed.drain(&mut primed_tail).unwrap(), 0);
        assert!(
            primed_tail[primed_drained - 1] != 0.0,
            "expected final drained sample of primed resonant bank to be nonzero"
        );

        // 4) An active resonant bank WITH history while a pending config is queued drains
        // only through its actual nonzero crossfade contribution window.
        let mut p_active_res = Processor::new(cfg).unwrap();
        let live_active_res = p_active_res.attach_live_control();
        let mut wa = vec![0.0_f32; 16];
        p_active_res.process(&mut wa).unwrap();
        live_active_res.publish(resonant).unwrap();
        let mut excite_res = vec![0.0_f32; 64];
        excite_res[0] = 1.0;
        p_active_res.process(&mut excite_res).unwrap();
        live_active_res.publish(lp2k).unwrap();
        let mut one_frame = [0.0_f32; 1];
        p_active_res.process(&mut one_frame).unwrap();

        p_active_res.finish();
        let expected_window = ((XFADE_FRAMES - 64 - 1) + (XFADE_FRAMES - 1)) as usize;
        let mut window_tail = vec![0.0_f32; expected_window + 64];
        let window_drained = p_active_res.drain(&mut window_tail).unwrap();
        assert_eq!(window_drained, expected_window);
        assert_eq!(p_active_res.drain(&mut window_tail).unwrap(), 0);
        assert!(
            window_tail[window_drained - 1].abs() > 0.0,
            "expected final sample of active resonant crossfade window to be nonzero, got {}",
            window_tail[window_drained - 1]
        );
    }

    #[test]
    fn eq_in_place_retune_to_zero_db_drains_resonant_tail_matching_continuous_render() {
        let mut cfg = Config {
            channels: 1,
            sample_rate: 48000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_global_count: 1,
            ..Config::default()
        };
        cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 60.0,
            gain_db: 12.0,
            q: 10.0,
        };

        let mut p_drain = Processor::new(cfg).unwrap();
        let live_drain = p_drain.attach_live_control();
        let mut p_cont = Processor::new(cfg).unwrap();
        let live_cont = p_cont.attach_live_control();

        // Feed a 1-second 60 Hz sine to fully excite the resonant peaking filter.
        let mut sine = vec![0.0_f32; 48000];
        for (i, sample) in sine.iter_mut().enumerate() {
            let t = i as f64 / 48000.0;
            *sample = (2.0 * std::f64::consts::PI * 60.0 * t).sin() as f32 * 0.25;
        }
        let mut sine_cont = sine.clone();
        p_drain.process(&mut sine).unwrap();
        p_cont.process(&mut sine_cont).unwrap();

        // Retune the peaking band to 0 dB in place and process 256 silent frames so the ramp completes.
        let mut zero_db_cfg = cfg;
        zero_db_cfg.eq_global_bands[0].gain_db = 0.0;
        live_drain.publish(zero_db_cfg).unwrap();
        live_cont.publish(zero_db_cfg).unwrap();

        let mut ramp_silence_drain = vec![0.0_f32; EQ_PARAM_RAMP_FRAMES as usize];
        let mut ramp_silence_cont = vec![0.0_f32; EQ_PARAM_RAMP_FRAMES as usize];
        p_drain.process(&mut ramp_silence_drain).unwrap();
        p_cont.process(&mut ramp_silence_cont).unwrap();
        assert!(p_drain.is_settled());
        assert!(p_cont.is_settled());

        // Drain p_drain to completion and compare against continuous rendering in p_cont.
        p_drain.finish();
        let mut drained_samples = Vec::new();
        let mut chunk = vec![0.0_f32; 1024];
        loop {
            let n = p_drain.drain(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            drained_samples.extend_from_slice(&chunk[..n]);
        }
        let drained = drained_samples.len();
        assert!(
            drained > 4800 && drained <= MAX_EQ_TAIL_FRAMES as usize,
            "expected resonant retune decay tail between 4800 and MAX_EQ_TAIL_FRAMES, got {drained}"
        );

        let mut cont_tail = vec![0.0_f32; drained];
        p_cont.process(&mut cont_tail).unwrap();
        assert!(
            cont_tail[0].abs() > 0.1,
            "expected strong resonant ringing on first post-ramp frame, got {}",
            cont_tail[0]
        );
        for (idx, (&d, &c)) in drained_samples.iter().zip(cont_tail.iter()).enumerate() {
            assert!(
                (d - c).abs() <= 1e-6,
                "drained sample mismatch at frame {idx}: drain={d}, cont={c}"
            );
        }

        // Verify continuous rendering immediately past the end of drain is decayed well below -60 dBFS.
        let mut post_tail = vec![0.0_f32; 256];
        p_cont.process(&mut post_tail).unwrap();
        let post_tail_peak = post_tail.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(
            post_tail_peak < 1e-4,
            "expected continuous-render output after drain end to be below -80 dBFS, got {post_tail_peak}"
        );

        // Once the warm state decay budget has elapsed in continuous rendering, finish/drain emits 0.
        p_cont.finish();
        assert_eq!(p_cont.drain(&mut chunk).unwrap(), 0);
    }

    #[test]
    fn eq_queued_in_place_retune_during_crossfade_drains_matching_continuous_render() {
        let base_cfg = Config {
            channels: 1,
            sample_rate: 48000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 0,
            eq_global_count: 0,
            ..Config::default()
        };
        let mut boost_cfg = base_cfg;
        boost_cfg.eq_enabled = 1;
        boost_cfg.eq_global_count = 1;
        boost_cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 60.0,
            gain_db: 12.0,
            q: 10.0,
        };
        let mut zero_db_cfg = boost_cfg;
        zero_db_cfg.eq_global_bands[0].gain_db = 0.0;

        // Subcase 1: finish() while the structural crossfade is still in flight and the in-place
        // 0 dB retune is queued in pending_config.
        // Subcase 2: feed silent frames through the remainder of the crossfade + queued 256-frame
        // retune ramp, then finish() once settled.
        for &finish_after_settle in &[false, true] {
            let mut p_drain = Processor::new(base_cfg).unwrap();
            let live_drain = p_drain.attach_live_control();
            let mut p_cont = Processor::new(base_cfg).unwrap();
            let live_cont = p_cont.attach_live_control();

            // Prime with a short 60 Hz sine before triggering the structural EQ-on crossfade.
            let mut lead = vec![0.0_f32; 256];
            for (i, sample) in lead.iter_mut().enumerate() {
                let t = i as f64 / 48000.0;
                *sample = (2.0 * std::f64::consts::PI * 60.0 * t).sin() as f32 * 0.25;
            }
            let mut lead_cont = lead.clone();
            p_drain.process(&mut lead).unwrap();
            p_cont.process(&mut lead_cont).unwrap();

            // Trigger structural crossfade from EQ off -> 60 Hz / Q=10 / +12 dB PK, then feed
            // 128 frames of 60 Hz sine so active_bank has warm state while xfade_left == 128.
            live_drain.publish(boost_cfg).unwrap();
            live_cont.publish(boost_cfg).unwrap();
            let mut mid_sine = vec![0.0_f32; (XFADE_FRAMES / 2) as usize];
            for (i, sample) in mid_sine.iter_mut().enumerate() {
                let t = (256 + i) as f64 / 48000.0;
                *sample = (2.0 * std::f64::consts::PI * 60.0 * t).sin() as f32 * 0.25;
            }
            let mut mid_sine_cont = mid_sine.clone();
            p_drain.process(&mut mid_sine).unwrap();
            p_cont.process(&mut mid_sine_cont).unwrap();
            assert!(!p_drain.is_settled());

            // Queue an in-place retune to 0 dB while the crossfade is still active, and process
            // 1 frame so both processors ingest the live update into EqState.pending_config.
            live_drain.publish(zero_db_cfg).unwrap();
            live_cont.publish(zero_db_cfg).unwrap();
            let mut ingest_drain = [0.0_f32; 1];
            let mut ingest_cont = [0.0_f32; 1];
            p_drain.process(&mut ingest_drain).unwrap();
            p_cont.process(&mut ingest_cont).unwrap();
            assert!(!p_drain.is_settled());

            if finish_after_settle {
                // Feed silent frames for the remaining crossfade + queued in-place ramp.
                let settle_frames = (XFADE_FRAMES / 2 - 1 + EQ_PARAM_RAMP_FRAMES) as usize;
                let mut silence_drain = vec![0.0_f32; settle_frames];
                let mut silence_cont = vec![0.0_f32; settle_frames];
                p_drain.process(&mut silence_drain).unwrap();
                p_cont.process(&mut silence_cont).unwrap();
                assert!(p_drain.is_settled());
                assert!(p_cont.is_settled());
            }

            p_drain.finish();
            let mut drained_samples = Vec::new();
            let mut chunk = vec![0.0_f32; 1024];
            loop {
                let n = p_drain.drain(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                drained_samples.extend_from_slice(&chunk[..n]);
            }
            let drained = drained_samples.len();
            assert!(
                drained > 4800 && drained <= MAX_EQ_TAIL_FRAMES as usize,
                "expected queued-retune tail between 4800 and MAX_EQ_TAIL_FRAMES (settled={finish_after_settle}), got {drained}"
            );

            let mut cont_tail = vec![0.0_f32; drained];
            p_cont.process(&mut cont_tail).unwrap();
            let first_cycle_peak = cont_tail[..800.min(drained)]
                .iter()
                .fold(0.0_f32, |m, &s| m.max(s.abs()));
            assert!(
                first_cycle_peak > 1e-2,
                "expected significant ringing in first 60 Hz cycle (settled={finish_after_settle}), got {first_cycle_peak}"
            );
            for (idx, (&d, &c)) in drained_samples.iter().zip(cont_tail.iter()).enumerate() {
                assert!(
                    (d - c).abs() <= 1e-6,
                    "queued-retune drained mismatch at frame {idx} (settled={finish_after_settle}): drain={d}, cont={c}"
                );
            }

            let mut post_tail = vec![0.0_f32; 256];
            p_cont.process(&mut post_tail).unwrap();
            let post_tail_peak = post_tail.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
            assert!(
                post_tail_peak < 1e-4,
                "expected continuous-render output after drain end below -80 dBFS (settled={finish_after_settle}), got {post_tail_peak}"
            );

            if finish_after_settle {
                p_cont.finish();
                assert_eq!(p_cont.drain(&mut chunk).unwrap(), 0);
            }
        }
    }

    #[test]
    fn ffi_boundary_rejects_legacy_v1_440_byte_config_before_copy() {
        #[repr(C)]
        struct LegacyConfigV1 {
            size: u32,
            version: u32,
            channels: u32,
            sample_rate: u32,
            bypass: u32,
            limiter: u32,
            lookahead_frames: u32,
            reserved: u32,
            master: f64,
            ceiling: f64,
            release_ms: f64,
            trim: [f64; 32],
            delay_frames: [u32; 32],
        }
        assert_eq!(std::mem::size_of::<LegacyConfigV1>(), 440);

        let v1 = LegacyConfigV1 {
            size: std::mem::size_of::<LegacyConfigV1>() as u32,
            version: 1,
            channels: 2,
            sample_rate: 48000,
            bypass: 0,
            limiter: 1,
            lookahead_frames: 48,
            reserved: 0,
            master: 1.0,
            ceiling: 0.99,
            release_ms: 50.0,
            trim: [1.0; 32],
            delay_frames: [0; 32],
        };
        let v1_ptr = (&v1 as *const LegacyConfigV1).cast::<Config>();
        assert!(unsafe { read_config_checked(v1_ptr) }.is_err());
        assert!(unsafe { nsp_output_dsp_create(v1_ptr) }.is_null());

        // Even an 8-byte header with v1 size/version or mismatched size must be rejected safely.
        let tiny_v1_header: [u32; 2] = [440, 1];
        let tiny_ptr = tiny_v1_header.as_ptr().cast::<Config>();
        assert!(unsafe { read_config_checked(tiny_ptr) }.is_err());
        assert!(unsafe { nsp_output_dsp_create(tiny_ptr) }.is_null());

        let wrong_size_v2_header: [u32; 2] = [440, CONFIG_ABI_VERSION];
        let wrong_size_ptr = wrong_size_v2_header.as_ptr().cast::<Config>();
        assert!(unsafe { read_config_checked(wrong_size_ptr) }.is_err());
        assert!(unsafe { nsp_output_dsp_create(wrong_size_ptr) }.is_null());

        let wrong_ver_header: [u32; 2] = [std::mem::size_of::<Config>() as u32, 1];
        let wrong_ver_ptr = wrong_ver_header.as_ptr().cast::<Config>();
        assert!(unsafe { read_config_checked(wrong_ver_ptr) }.is_err());
        assert!(unsafe { nsp_output_dsp_create(wrong_ver_ptr) }.is_null());

        let legacy_v2_header: [u32; 2] = [17480, 2];
        let legacy_v2_ptr = legacy_v2_header.as_ptr().cast::<Config>();
        assert!(unsafe { read_config_checked(legacy_v2_ptr) }.is_err());
        assert!(unsafe { nsp_output_dsp_create(legacy_v2_ptr) }.is_null());

        assert!(unsafe { read_config_checked(std::ptr::null()) }.is_err());

        // Valid v3 Config is accepted and constructs a working processor.
        let valid = Config::default();
        assert!(unsafe { read_config_checked(&valid) }.is_ok());
        let handle = unsafe { nsp_output_dsp_create(&valid) };
        assert!(!handle.is_null());
        unsafe { nsp_output_dsp_destroy(handle) };
    }

    #[test]
    fn fir_convolution_boost_peaks_protected_by_true_peak_limiter_and_drains_exact_tail() {
        let cfg = Config {
            channels: 4,
            limiter: 1,
            ceiling: 0.75,
            lookahead_frames: 48,
            ..Config::default()
        };
        let mut processor = Processor::new(cfg).unwrap();
        // 600-tap impulse response with +6 dB boost at tap 0 and an echo at tap 599
        let mut ir = vec![0.0_f32; 600];
        ir[0] = 2.0;
        ir[599] = 0.25;
        let bank = crate::convolution::ConvolverBank::from_impulses(
            &[Some(&ir), Some(&ir), Some(&ir), Some(&ir)],
            true,
            0.0,
        )
        .unwrap();
        processor.set_convolution(Some(Box::new(bank))).unwrap();

        let mut block = vec![0.0_f32; 480 * 4];
        for f in 0..480 {
            let v = 0.6 * (std::f64::consts::TAU * 1000.0 * f as f64 / 48000.0).sin() as f32;
            for ch in 0..4 {
                block[f * 4 + ch] = v;
            }
        }
        processor.process(&mut block).unwrap();
        let max_post = block.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
        assert!(
            max_post <= 0.751,
            "FIR boost peak {max_post} exceeded limiter ceiling 0.75"
        );

        processor.finish();
        let mut drained_frames = 0usize;
        let mut drain_buf = vec![0.0_f32; 256 * 4];
        let mut last_nonzero_frame = 0usize;
        loop {
            let n = processor.drain(&mut drain_buf).unwrap();
            if n == 0 {
                break;
            }
            for f in 0..n {
                let frame_peak = drain_buf[f * 4..(f + 1) * 4]
                    .iter()
                    .fold(0.0_f32, |m, &x| m.max(x.abs()));
                assert!(
                    frame_peak <= 0.751,
                    "drain peak {frame_peak} exceeded limiter ceiling"
                );
                if frame_peak > 1e-4 {
                    last_nonzero_frame = drained_frames + f;
                }
            }
            drained_frames += n;
        }
        // Expected tail: lookahead (48) + conv_tail (599) = 647 frames.
        assert_eq!(drained_frames, 48 + 599);
        // The echo at tap 599 from the last input frame (479) arrives at drain frame 599 + 48 - 1 = 646
        assert!(
            last_nonzero_frame >= 600,
            "expected echo in drained tail, last nonzero was {last_nonzero_frame}"
        );
    }

    #[test]
    fn live_convolution_toggle_crossfades_cleanly_without_clicks_or_stale_tail() {
        let cfg = Config {
            channels: 2,
            limiter: 0,
            lookahead_frames: 0,
            ..Config::default()
        };
        let mut processor = Processor::new(cfg).unwrap();
        let _live_dsp = processor.attach_live_control();
        let live_conv = processor.attach_live_convolution();

        // Impulse response: unity + delayed echo at tap 400
        let mut ir = vec![0.0_f32; 512];
        ir[0] = 0.5;
        ir[400] = 0.4;
        let bank1 =
            crate::convolution::ConvolverBank::from_impulses(&[Some(&ir), Some(&ir)], true, 0.0)
                .unwrap();
        live_conv.publish(Some(Box::new(bank1))).unwrap();

        // Feed a constant DC signal of 0.5 for 512 frames: should smoothly ramp from dry (0.5) to wet (0.25 then 0.45).
        let mut blk = vec![0.5_f32; 512 * 2];
        processor.process(&mut blk).unwrap();
        let mut max_step = 0.0_f32;
        for f in 1..260 {
            let step = (blk[f * 2] - blk[(f - 1) * 2]).abs();
            max_step = max_step.max(step);
        }
        assert!(
            max_step < 0.01,
            "unexpected click during convolution fade-in: max_step={max_step}"
        );

        // Now disable convolution via live handoff and feed silence for 512 frames.
        live_conv.publish(None).unwrap();
        let mut fade_out = vec![0.0_f32; 512 * 2];
        processor.process(&mut fade_out).unwrap();
        // After XFADE_FRAMES (256), output must be strictly 0.0 (no stale tail).
        for f in 260..512 {
            assert_eq!(fade_out[f * 2], 0.0, "stale tail at frame {f}");
        }

        // Re-enable with a fresh bank while feeding silence: must output strictly 0.0 (no stale tail from before).
        let bank2 =
            crate::convolution::ConvolverBank::from_impulses(&[Some(&ir), Some(&ir)], true, 0.0)
                .unwrap();
        live_conv.publish(Some(Box::new(bank2))).unwrap();
        let mut silent_re_enable = vec![0.0_f32; 512 * 2];
        processor.process(&mut silent_re_enable).unwrap();
        assert!(
            silent_re_enable.iter().all(|&s| s == 0.0),
            "re-enabling convolution produced stale tail artifacts"
        );
    }

    #[test]
    fn live_convolution_identical_reload_preserves_steady_state_and_history() {
        let cfg = Config {
            channels: 2,
            limiter: 0,
            lookahead_frames: 0,
            ..Config::default()
        };
        let mut processor = Processor::new(cfg).unwrap();
        let live_dsp = processor.attach_live_control();
        let live_conv = processor.attach_live_convolution();

        // Single -1.0 tap with steady +0.5 input -> settled output is -0.5.
        let neg_one = [-1.0_f32];
        let bank1 = crate::convolution::ConvolverBank::from_impulses(
            &[Some(&neg_one), Some(&neg_one)],
            true,
            0.0,
        )
        .unwrap();
        processor.set_convolution(Some(Box::new(bank1))).unwrap();

        let mut warmup = vec![0.5_f32; 512 * 2];
        processor.process(&mut warmup).unwrap();
        assert!(warmup.iter().all(|&s| (s - (-0.5)).abs() < 1e-6));

        // Simulate an unrelated live edit resubmitting the exact same IR.
        let bank1_dup = crate::convolution::ConvolverBank::from_impulses(
            &[Some(&neg_one), Some(&neg_one)],
            true,
            0.0,
        )
        .unwrap();
        live_conv.publish(Some(Box::new(bank1_dup))).unwrap();
        live_dsp.publish(cfg).unwrap();

        let mut after_reload = vec![0.5_f32; 512 * 2];
        processor.process(&mut after_reload).unwrap();
        for (i, &s) in after_reload.iter().enumerate() {
            assert!(
                s < 0.0 && (s - (-0.5)).abs() < 1e-6,
                "identical IR reload perturbed settled output at sample {i}: {s}"
            );
        }

        // Also verify multi-tap delay-line/FDL history is preserved across an identical reload.
        let mut echo_ir = vec![0.0_f32; 512];
        echo_ir[0] = 0.25;
        echo_ir[400] = -0.5;
        let mut proc2 = Processor::new(cfg).unwrap();
        let live_conv2 = proc2.attach_live_convolution();
        let echo_bank = crate::convolution::ConvolverBank::from_impulses(
            &[Some(&echo_ir), Some(&echo_ir)],
            true,
            0.0,
        )
        .unwrap();
        proc2.set_convolution(Some(Box::new(echo_bank))).unwrap();

        // Feed impulse at frame 0, process 200 frames so the echo at frame 400 is still in flight.
        let mut part1 = vec![0.0_f32; 200 * 2];
        part1[0] = 1.0;
        part1[1] = 1.0;
        proc2.process(&mut part1).unwrap();
        assert!((part1[0] - 0.25).abs() < 1e-5);

        // Resubmit identical IR mid-tail.
        let echo_bank_dup = crate::convolution::ConvolverBank::from_impulses(
            &[Some(&echo_ir), Some(&echo_ir)],
            true,
            0.0,
        )
        .unwrap();
        live_conv2.publish(Some(Box::new(echo_bank_dup))).unwrap();

        let mut part2 = vec![0.0_f32; 300 * 2];
        proc2.process(&mut part2).unwrap();
        // Frame 400 overall is index 200 inside part2; echo must arrive intact at -0.5.
        assert!(
            (part2[200 * 2] - (-0.5)).abs() < 1e-5,
            "identical IR reload lost in-flight echo history: got {}",
            part2[200 * 2]
        );
    }

    #[test]
    fn live_convolution_ir_swap_crossfades_old_to_new_without_dry_dip() {
        let cfg = Config {
            channels: 2,
            limiter: 0,
            lookahead_frames: 0,
            ..Config::default()
        };
        let mut processor = Processor::new(cfg).unwrap();
        let _live_dsp = processor.attach_live_control();
        let live_conv = processor.attach_live_convolution();

        // Start settled on -1.0 tap -> steady +0.5 input produces -0.5 output.
        let ir_old = [-1.0_f32];
        let bank_old = crate::convolution::ConvolverBank::from_impulses(
            &[Some(&ir_old), Some(&ir_old)],
            true,
            0.0,
        )
        .unwrap();
        processor.set_convolution(Some(Box::new(bank_old))).unwrap();

        let mut warmup = vec![0.5_f32; 256 * 2];
        processor.process(&mut warmup).unwrap();
        assert!(warmup.iter().all(|&s| (s - (-0.5)).abs() < 1e-6));

        // Swap to -0.5 tap -> should smoothly crossfade -0.5 -> -0.25 over XFADE_FRAMES, never dipping to dry +0.5.
        let ir_new = [-0.5_f32];
        let bank_new = crate::convolution::ConvolverBank::from_impulses(
            &[Some(&ir_new), Some(&ir_new)],
            true,
            0.0,
        )
        .unwrap();
        live_conv.publish(Some(Box::new(bank_new))).unwrap();

        let mut swapped = vec![0.5_f32; 512 * 2];
        processor.process(&mut swapped).unwrap();

        let mut max_step = 0.0_f32;
        for f in 0..512 {
            let s = swapped[f * 2];
            assert!(
                (-0.501..=-0.249).contains(&s),
                "IR swap dipped outside [-0.5, -0.25] at frame {f}: {s}"
            );
            if f > 0 {
                max_step = max_step.max((s - swapped[(f - 1) * 2]).abs());
            }
        }
        assert!(
            max_step < 0.005,
            "unexpected click during IR swap crossfade: max_step={max_step}"
        );
        // First frame should be very close to old (-0.5), midpoint near -0.375, settled at -0.25.
        assert!((swapped[0] - (-0.5)).abs() < 0.005, "{}", swapped[0]);
        assert!(
            (swapped[127 * 2] - (-0.375)).abs() < 0.005,
            "{}",
            swapped[127 * 2]
        );
        for f in 260..512 {
            assert!(
                (swapped[f * 2] - (-0.25)).abs() < 1e-6,
                "post-swap sample at frame {f} did not settle to -0.25: {}",
                swapped[f * 2]
            );
        }
        // Reclaim retired old bank cleanly on control thread.
        live_conv.reclaim_retired();
    }

    #[test]
    fn live_convolution_mid_crossfade_reversal_preserves_continuity_and_bounded_work() {
        let cfg = Config {
            channels: 2,
            limiter: 0,
            lookahead_frames: 0,
            ..Config::default()
        };
        let mut processor = Processor::new(cfg).unwrap();
        let _live_dsp = processor.attach_live_control();
        let live_conv = processor.attach_live_convolution();

        let make_bank = |tap: f32| {
            let ir = [tap];
            Box::new(
                crate::convolution::ConvolverBank::from_impulses(
                    &[Some(&ir), Some(&ir)],
                    true,
                    0.0,
                )
                .unwrap(),
            )
        };

        // Keep input at +0.5, warm a single [-1] tap for 512 frames -> settled at -0.5.
        processor.set_convolution(Some(make_bank(-1.0))).unwrap();
        let mut warmup = vec![0.5_f32; 512 * 2];
        processor.process(&mut warmup).unwrap();
        assert!(warmup.iter().all(|&s| (s - (-0.5)).abs() < 1e-6));

        // Change to [+1] for 64 frames -> crosses -0.5 toward +0.5, reaching -0.25 at frame 63.
        live_conv.publish(Some(make_bank(1.0))).unwrap();
        let mut mid = vec![0.5_f32; 64 * 2];
        processor.process(&mut mid).unwrap();
        assert!(
            (mid[63 * 2] - (-0.25)).abs() < 1e-5,
            "expected -0.25 at frame 63, got {}",
            mid[63 * 2]
        );
        assert_eq!(processor.conv_xfade_left, XFADE_FRAMES - 64);

        // Publish an intermediate IR and then switch back to [-1] mid-crossfade.
        // Coalescing drops superseded unconsumed banks on the control thread while keeping
        // at most two ConvolverBanks (conv + conv_prev) active on the audio thread.
        live_conv.publish(Some(make_bank(0.25))).unwrap();
        live_conv.publish(Some(make_bank(-1.0))).unwrap();

        let mut after = vec![0.5_f32; 512 * 2];
        processor.process(&mut after).unwrap();

        // Check continuity across the 64 -> 65 boundary (no jump from -0.25 to +0.49609375).
        let boundary_step = (after[0] - mid[63 * 2]).abs();
        let max_expected_step = (1.0 / XFADE_FRAMES as f32) + 1e-5;
        assert!(
            boundary_step <= max_expected_step,
            "discontinuity at mid-fade reversal boundary: prev={} next={} step={}",
            mid[63 * 2],
            after[0],
            boundary_step
        );

        // Check frame-to-frame continuity across the entire 512-frame completion + reversal.
        let mut max_step = boundary_step;
        for f in 1..512 {
            let step = (after[f * 2] - after[(f - 1) * 2]).abs();
            max_step = max_step.max(step);
            assert!(
                after[f * 2].is_finite(),
                "non-finite sample at frame {f}: {}",
                after[f * 2]
            );
        }
        assert!(
            max_step <= max_expected_step,
            "excessive step during mid-fade reversal: max_step={max_step}"
        );

        // After the remaining 192 frames of [-1]->[+1] plus 256 frames of [+1]->[-1] (448 frames),
        // the output must settle cleanly back to -0.5 with conv_prev retired.
        assert_eq!(processor.conv_xfade_left, 0);
        assert!(processor.conv_prev.is_none());
        for f in 450..512 {
            assert!(
                (after[f * 2] - (-0.5)).abs() < 1e-6,
                "post-reversal sample at frame {f} did not settle to -0.5: {}",
                after[f * 2]
            );
        }
        live_conv.reclaim_retired();
    }

    #[test]
    fn live_convolution_mid_disable_finish_caps_tail_at_remaining_audible_fade() {
        let cfg = Config {
            channels: 1,
            sample_rate: 48_000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            ..Config::default()
        };
        let mut ir = vec![0.0_f32; 65_536];
        ir[0] = 1.0;
        ir[32] = 0.2;
        ir[160] = 0.5;
        ir[65_535] = 0.3;

        let mut processor = Processor::new(cfg).unwrap();
        let bank =
            crate::convolution::ConvolverBank::from_impulses(&[Some(&ir)], true, 0.0).unwrap();
        processor.set_convolution(Some(Box::new(bank))).unwrap();
        let live_conv = processor.attach_live_convolution();

        // Feed a final 0.5 impulse, disable convolution, process 64 silent frames, and finish.
        let mut impulse = [0.5_f32];
        processor.process(&mut impulse).unwrap();
        assert!((impulse[0] - 0.5).abs() < 1e-6);

        live_conv.publish(None).unwrap();
        let mut silence = vec![0.0_f32; 64];
        processor.process(&mut silence).unwrap();

        processor.finish();
        let mut drained = Vec::new();
        let mut chunk = vec![0.0_f32; 64];
        loop {
            let n = processor.drain(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            drained.extend_from_slice(&chunk[..n]);
        }

        // Remaining audible fade is (256 - 64) - 1 = 191 frames (the 192nd step lands on 0.0).
        let expected_frames = (XFADE_FRAMES - 64 - 1) as usize;
        assert_eq!(
            drained.len(),
            expected_frames,
            "expected mid-disable finish to cap tail at {expected_frames} audible fade frames, got {}",
            drained.len()
        );
        // Tap 160 arrives at drain index 95 (64 + 95 + 1 = 160) with conv_mix = 96 / 256.
        let expected_tap160 = 0.5_f32 * 0.5_f32 * (96.0_f32 / XFADE_FRAMES as f32);
        assert!(
            (drained[95] - expected_tap160).abs() < 1e-5,
            "expected audible tap 160 at drain index 95 ({expected_tap160}), got {}",
            drained[95]
        );
        let last_nonzero = drained
            .iter()
            .rposition(|&s| s.abs() > 1e-7)
            .expect("expected audible tap 160 in drained tail");
        assert_eq!(last_nonzero, 95);
        assert_eq!(processor.drain(&mut chunk).unwrap(), 0);
        live_conv.reclaim_retired();

        // Boundary check: after 255 silent frames (conv_mix == 1/256), the next step lands on 0.0
        // so finish() must report 0 audible frames.
        let mut boundary = Processor::new(cfg).unwrap();
        let bank2 =
            crate::convolution::ConvolverBank::from_impulses(&[Some(&ir)], true, 0.0).unwrap();
        boundary.set_convolution(Some(Box::new(bank2))).unwrap();
        let live_conv2 = boundary.attach_live_convolution();
        let mut imp2 = [0.5_f32];
        boundary.process(&mut imp2).unwrap();
        live_conv2.publish(None).unwrap();
        let mut silence255 = vec![0.0_f32; (XFADE_FRAMES - 1) as usize];
        boundary.process(&mut silence255).unwrap();
        boundary.finish();
        assert_eq!(boundary.drain(&mut chunk).unwrap(), 0);
        live_conv2.reclaim_retired();
    }

    #[test]
    fn live_convolution_ir_swap_during_solo_and_clear_restores_original_mute_mask() {
        let channels = 4usize;
        let orig_mute_mask = 1u32 << 1; // R muted
        let orig_invert_mask = 1u32 << 2; // C inverted
        let solo_l_mask = (1u32 << 1) | (1u32 << 2) | (1u32 << 3); // Solo L (ch 0)

        let base_cfg = Config {
            channels: channels as u32,
            sample_rate: 48_000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            mute_mask: orig_mute_mask,
            invert_mask: orig_invert_mask,
            ..Config::default()
        };

        let mut processor = Processor::new(base_cfg).unwrap();
        let ir_a = [-1.0_f32];
        let ir_b = [-0.5_f32];
        let make_bank = |ir: &[f32]| {
            let refs = vec![Some(ir); channels];
            Box::new(crate::convolution::ConvolverBank::from_impulses(&refs, true, 0.0).unwrap())
        };
        processor.set_convolution(Some(make_bank(&ir_a))).unwrap();
        let live_dsp = processor.attach_live_control();
        let live_conv = processor.attach_live_convolution();

        // Warm with steady +0.5 on all 4 channels.
        let mut buf = vec![0.5_f32; 512 * channels];
        processor.process(&mut buf).unwrap();
        let last = &buf[(512 - 1) * channels..];
        assert!((last[0] - (-0.5)).abs() < 1e-5, "L initial: {}", last[0]);
        assert!(last[1].abs() < 1e-6, "R initial muted: {}", last[1]);
        assert!(
            (last[2] - 0.5).abs() < 1e-5,
            "C initial inverted: {}",
            last[2]
        );
        assert!((last[3] - (-0.5)).abs() < 1e-5, "LFE initial: {}", last[3]);

        // Engage Solo on L (ch 0) while keeping IR A unchanged.
        let solo_cfg = Config {
            mute_mask: solo_l_mask,
            ..base_cfg
        };
        live_dsp.publish(solo_cfg).unwrap();
        live_conv.publish(Some(make_bank(&ir_a))).unwrap();
        let mut solo_warm = vec![0.5_f32; 2560 * channels];
        processor.process(&mut solo_warm).unwrap();
        let solo_last = &solo_warm[(2560 - 1) * channels..];
        assert!(
            (solo_last[0] - (-0.5)).abs() < 1e-5,
            "L during Solo: {}",
            solo_last[0]
        );
        for (ch, &sample) in solo_last.iter().enumerate().take(channels).skip(1) {
            assert!(sample.abs() < 1e-6, "ch {ch} muted during Solo: {sample}");
        }

        // Swap IR A (-1.0) -> IR B (-0.5) while Solo remains active.
        live_dsp.publish(solo_cfg).unwrap();
        live_conv.publish(Some(make_bank(&ir_b))).unwrap();
        let mut swap_buf = vec![0.5_f32; 512 * channels];
        processor.process(&mut swap_buf).unwrap();
        let mut prev_l = -0.5_f32;
        for f in 0..512 {
            let l = swap_buf[f * channels];
            assert!(
                (-0.501..=-0.249).contains(&l),
                "L dipped outside [-0.5, -0.25] during Solo IR swap at frame {f}: {l}"
            );
            assert!(
                (l - prev_l).abs() < 0.005,
                "discontinuity on L during Solo IR swap at frame {f}: {prev_l} -> {l}"
            );
            prev_l = l;
            for ch in 1..channels {
                assert!(
                    swap_buf[f * channels + ch].abs() < 1e-6,
                    "non-solo ch {ch} leaked during Solo IR swap at frame {f}: {}",
                    swap_buf[f * channels + ch]
                );
            }
        }
        assert!((swap_buf[(512 - 1) * channels] - (-0.25)).abs() < 1e-5);

        // Clear Solo -> restore original mute_mask (R muted) & invert_mask (C inverted) while keeping IR B.
        live_dsp.publish(base_cfg).unwrap();
        live_conv.publish(Some(make_bank(&ir_b))).unwrap();
        let mut restored_buf = vec![0.5_f32; 2560 * channels];
        processor.process(&mut restored_buf).unwrap();
        for f in 0..2560 {
            // L was unmuted before and after, and IR B is unchanged -> stays steady at -0.25.
            assert!(
                (restored_buf[f * channels] - (-0.25)).abs() < 1e-5,
                "L shifted during Solo clear at frame {f}: {}",
                restored_buf[f * channels]
            );
            // R was muted originally and during Solo -> stays strictly 0.0.
            assert!(
                restored_buf[f * channels + 1].abs() < 1e-6,
                "R unmuted after Solo clear at frame {f}: {}",
                restored_buf[f * channels + 1]
            );
        }
        let restored_last = &restored_buf[(2560 - 1) * channels..];
        assert!(
            (restored_last[0] - (-0.25)).abs() < 1e-5,
            "L restored: {}",
            restored_last[0]
        );
        assert!(
            restored_last[1].abs() < 1e-6,
            "R restored muted: {}",
            restored_last[1]
        );
        assert!(
            (restored_last[2] - 0.25).abs() < 1e-5,
            "C restored inverted with IR B: {}",
            restored_last[2]
        );
        assert!(
            (restored_last[3] - (-0.25)).abs() < 1e-5,
            "LFE restored unmuted with IR B: {}",
            restored_last[3]
        );
        live_conv.reclaim_retired();
    }

    #[test]
    fn per_channel_mute_and_invert_flags_prevent_neutral_bypass_and_ramp_smoothly() {
        let mut base = Config {
            channels: 4,
            limiter: 0,
            lookahead_frames: 0,
            ..Config::default()
        };
        assert!(base.neutral());

        base.mute_mask = 1 << 1;
        assert!(!base.neutral());
        base.mute_mask = 0;
        base.invert_mask = 1 << 2;
        assert!(!base.neutral());
        base.invert_mask = 0;
        assert!(base.neutral());

        // Steady-state mute and polarity inversion preserve positive trim values.
        let mut cfg = Config {
            channels: 4,
            limiter: 0,
            lookahead_frames: 0,
            mute_mask: (1 << 1) | (1 << 3),
            invert_mask: (1 << 2) | (1 << 3),
            ..Config::default()
        };
        cfg.trim[0] = 0.8;
        cfg.trim[1] = 0.7;
        cfg.trim[2] = 0.6;
        cfg.trim[3] = 0.5;
        assert!(cfg.validate().is_ok());
        let mut proc = Processor::new(cfg).unwrap();
        let mut pcm = [1.0_f32, 1.0, 1.0, 1.0];
        proc.process(&mut pcm).unwrap();
        assert!((pcm[0] - 0.8).abs() < 1e-6);
        assert_eq!(pcm[1], 0.0);
        assert!((pcm[2] + 0.6).abs() < 1e-6);
        assert_eq!(pcm[3], 0.0);

        // Live transitions ramp smoothly without clicks when toggling mute and polarity invert.
        let mut live_cfg = Config {
            channels: 2,
            limiter: 0,
            lookahead_frames: 0,
            ..Config::default()
        };
        live_cfg.trim[0] = 0.5;
        live_cfg.trim[1] = 0.5;
        let mut live_proc = Processor::new(live_cfg).unwrap();
        let control = live_proc.attach_live_control();

        let mut next = live_cfg;
        next.mute_mask = 1 << 0;
        next.invert_mask = 1 << 1;
        control.publish(next).unwrap();

        let mut prev_ch0 = 0.5_f32;
        let mut prev_ch1 = 0.5_f32;
        let mut max_step_ch0 = 0.0_f32;
        let mut max_step_ch1 = 0.0_f32;
        let frames = (GAIN_RAMP_FRAMES as usize) + 32;
        let mut buf = vec![1.0_f32; frames * 2];
        live_proc.process(&mut buf).unwrap();
        for f in 0..frames {
            let s0 = buf[f * 2];
            let s1 = buf[f * 2 + 1];
            max_step_ch0 = max_step_ch0.max((s0 - prev_ch0).abs());
            max_step_ch1 = max_step_ch1.max((s1 - prev_ch1).abs());
            prev_ch0 = s0;
            prev_ch1 = s1;
        }
        assert!(
            max_step_ch0 < 0.01,
            "mute ramp step too large: {max_step_ch0}"
        );
        assert!(
            max_step_ch1 < 0.01,
            "invert ramp step too large: {max_step_ch1}"
        );
        assert!(
            prev_ch0.abs() < 1e-6,
            "muted channel should settle at 0, got {prev_ch0}"
        );
        assert!(
            (prev_ch1 + 0.5).abs() < 1e-6,
            "inverted channel should settle at -0.5, got {prev_ch1}"
        );

        // Unmute ch0 while keeping trim[0] == 0.5 and clear invert on ch1.
        control.publish(live_cfg).unwrap();
        let mut restore = vec![1.0_f32; frames * 2];
        live_proc.process(&mut restore).unwrap();
        let last = (frames - 1) * 2;
        assert!((restore[last] - 0.5).abs() < 1e-6);
        assert!((restore[last + 1] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn mute_and_polarity_apply_across_steady_eq_and_transitioning_delay_paths() {
        let channels = 4usize;
        let mut steady_cfg = Config {
            channels: channels as u32,
            sample_rate: 48000,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_global_count: 1,
            mute_mask: 1 << 1,
            invert_mask: 1 << 2,
            ..Config::default()
        };
        // 0 dB peaking filter keeps DC unity gain while exercising the tiled steady_eq path.
        steady_cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 1000.0,
            gain_db: 0.0,
            q: 1.0,
        };
        steady_cfg.trim[0] = 0.8;
        steady_cfg.trim[1] = 0.7;
        steady_cfg.trim[2] = 0.6;
        steady_cfg.trim[3] = 0.5;

        let mut proc = Processor::new(steady_cfg).unwrap();
        let control = proc.attach_live_control();
        let frames = (GAIN_RAMP_FRAMES as usize) + 64;

        // 1) Steady-state tiled EQ path (gains_settled == true)
        let mut steady_buf = vec![1.0_f32; frames * channels];
        proc.process(&mut steady_buf).unwrap();
        let last = (frames - 1) * channels;
        assert!((steady_buf[last] - 0.8).abs() < 1e-5);
        assert!(steady_buf[last + 1].abs() < 1e-6);
        assert!((steady_buf[last + 2] + 0.6).abs() < 1e-5);
        assert!((steady_buf[last + 3] - 0.5).abs() < 1e-5);

        // 2) Steady EQ with live mute/invert ramp (gains_settled == false)
        let mut ramp_cfg = steady_cfg;
        ramp_cfg.mute_mask = 1 << 0;
        ramp_cfg.invert_mask = 1 << 3;
        control.publish(ramp_cfg).unwrap();
        let mut ramp_buf = vec![1.0_f32; frames * channels];
        proc.process(&mut ramp_buf).unwrap();
        assert!(ramp_buf[last].abs() < 1e-6);
        assert!((ramp_buf[last + 1] - 0.7).abs() < 1e-5);
        assert!((ramp_buf[last + 2] - 0.6).abs() < 1e-5);
        assert!((ramp_buf[last + 3] + 0.5).abs() < 1e-5);

        // 3) Transitioning in-place EQ retune + delay ring path (!steady_eq && use_delay_ring)
        let mut xfade_delay_cfg = ramp_cfg;
        xfade_delay_cfg.eq_global_bands[0].frequency_hz = 2000.0;
        xfade_delay_cfg.delay_frames[0] = 4;
        xfade_delay_cfg.delay_frames[1] = 2;
        xfade_delay_cfg.mute_mask = 1 << 2;
        xfade_delay_cfg.invert_mask = 1 << 1;
        control.publish(xfade_delay_cfg).unwrap();
        let mut xfade_buf = vec![1.0_f32; frames * channels];
        proc.process(&mut xfade_buf).unwrap();
        assert!((xfade_buf[last] - 0.8).abs() < 1e-5);
        assert!((xfade_buf[last + 1] + 0.7).abs() < 1e-5);
        assert!(xfade_buf[last + 2].abs() < 1e-6);
        assert!((xfade_buf[last + 3] - 0.5).abs() < 1e-5);

        // 4) Structural EQ crossfade (add a second 0 dB peaking band) + mute/invert change
        let mut struct_cfg = xfade_delay_cfg;
        struct_cfg.eq_global_count = 2;
        struct_cfg.eq_global_bands[1] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 4000.0,
            gain_db: 0.0,
            q: 1.0,
        };
        struct_cfg.mute_mask = 1 << 3;
        struct_cfg.invert_mask = 1 << 0;
        control.publish(struct_cfg).unwrap();
        let mut struct_buf = vec![1.0_f32; frames * channels];
        proc.process(&mut struct_buf).unwrap();
        assert!((struct_buf[last] + 0.8).abs() < 1e-5);
        assert!((struct_buf[last + 1] - 0.7).abs() < 1e-5);
        assert!((struct_buf[last + 2] - 0.6).abs() < 1e-5);
        assert!(struct_buf[last + 3].abs() < 1e-6);
    }

    #[test]
    fn live_eq_edit_on_channel_r_causes_zero_transient_error_on_untouched_channel_l() {
        for &gain_db in &[-12.0_f64, 12.0_f64] {
            let mut cfg = Config {
                channels: 2,
                sample_rate: 48000,
                master: 1.0,
                limiter: 0,
                lookahead_frames: 0,
                eq_enabled: 1,
                ..Config::default()
            };
            cfg.eq_channel_counts[0] = 1;
            cfg.eq_channel_bands[0][0] = EqBand {
                enabled: 1,
                filter_type: EQ_FILTER_PK,
                frequency_hz: 60.0,
                gain_db,
                q: 10.0,
            };
            cfg.eq_channel_counts[1] = 1;
            cfg.eq_channel_bands[1][0] = EqBand {
                enabled: 1,
                filter_type: EQ_FILTER_PK,
                frequency_hz: 1000.0,
                gain_db: 3.0,
                q: 2.0,
            };

            let mut p_edit = Processor::new(cfg).unwrap();
            let live = p_edit.attach_live_control();
            let mut p_ref = Processor::new(cfg).unwrap();

            let make_stereo = |start: usize, frames: usize| -> Vec<f32> {
                let mut buf = vec![0.0_f32; frames * 2];
                for f in 0..frames {
                    let t = (start + f) as f64 / 48000.0;
                    buf[f * 2] = (0.1 * (std::f64::consts::TAU * 60.0 * t).sin()) as f32;
                    buf[f * 2 + 1] = (0.1 * (std::f64::consts::TAU * 1000.0 * t).sin()) as f32;
                }
                buf
            };

            // Warm up 1.0 s (48000 frames) so the 60 Hz Q=10 filter reaches full steady state.
            let mut warm_edit = make_stereo(0, 48000);
            let mut warm_ref = warm_edit.clone();
            p_edit.process(&mut warm_edit).unwrap();
            p_ref.process(&mut warm_ref).unwrap();

            // 1) In-place retune on channel R only.
            let mut cfg_r_retune = cfg;
            cfg_r_retune.eq_channel_bands[1][0].gain_db = -6.0;
            cfg_r_retune.eq_channel_bands[1][0].frequency_hz = 1200.0;
            live.publish(cfg_r_retune).unwrap();

            let mut blk1_edit = make_stereo(48000, 16000);
            let mut blk1_ref = blk1_edit.clone();
            p_edit.process(&mut blk1_edit).unwrap();
            p_ref.process(&mut blk1_ref).unwrap();

            let mut max_err_l = 0.0_f64;
            for f in 0..16000 {
                max_err_l = max_err_l.max((blk1_edit[f * 2] - blk1_ref[f * 2]).abs() as f64);
            }
            assert_eq!(
                max_err_l, 0.0,
                "untouched channel L (gain={gain_db} dB) deviated during in-place edit on R: {max_err_l}"
            );

            // 2) Structural edit (add stage + change filter type) on channel R only.
            let mut cfg_r_struct = cfg_r_retune;
            cfg_r_struct.eq_channel_counts[1] = 2;
            cfg_r_struct.eq_channel_bands[1][0].filter_type = EQ_FILTER_HS;
            cfg_r_struct.eq_channel_bands[1][1] = EqBand {
                enabled: 1,
                filter_type: EQ_FILTER_LP,
                frequency_hz: 6000.0,
                gain_db: 0.0,
                q: 0.707,
            };
            live.publish(cfg_r_struct).unwrap();

            let mut blk2_edit = make_stereo(64000, 16000);
            let mut blk2_ref = blk2_edit.clone();
            p_edit.process(&mut blk2_edit).unwrap();
            p_ref.process(&mut blk2_ref).unwrap();

            let mut max_err_l_struct = 0.0_f64;
            for f in 0..16000 {
                max_err_l_struct =
                    max_err_l_struct.max((blk2_edit[f * 2] - blk2_ref[f * 2]).abs() as f64);
            }
            assert_eq!(
                max_err_l_struct, 0.0,
                "untouched channel L (gain={gain_db} dB) deviated during structural edit on R: {max_err_l_struct}"
            );
            assert!(p_edit.is_settled());
        }
    }

    #[test]
    fn live_eq_same_band_retune_60hz_q10_is_monotonic_without_rms_dip() {
        let mut cfg = Config {
            channels: 2,
            sample_rate: 48000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            ..Config::default()
        };
        cfg.eq_channel_counts[0] = 1;
        cfg.eq_channel_bands[0][0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 60.0,
            gain_db: 12.0,
            q: 10.0,
        };

        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        let make_block = |start: usize, frames: usize| -> Vec<f32> {
            let mut buf = vec![0.0_f32; frames * 2];
            for f in 0..frames {
                let t = (start + f) as f64 / 48000.0;
                let s = (0.1 * (std::f64::consts::TAU * 60.0 * t).sin()) as f32;
                buf[f * 2] = s;
                buf[f * 2 + 1] = s;
            }
            buf
        };

        // Warm up 1.5 s so 60 Hz Q=10 is fully settled.
        let mut warm = make_block(0, 72000);
        p.process(&mut warm).unwrap();

        let rms_db = |samples: &[f32], start_f: usize, len_f: usize| -> f64 {
            let mut sum_sq = 0.0_f64;
            for f in start_f..(start_f + len_f) {
                let v = samples[f * 2] as f64;
                sum_sq += v * v;
            }
            let rms = (sum_sq / len_f as f64).sqrt();
            20.0 * (rms / (0.1 / std::f64::consts::SQRT_2)).log10()
        };

        // One exact 60 Hz cycle is 800 frames at 48 kHz.
        let pre_rms_db = rms_db(&warm, 72000 - 800, 800);
        assert!(
            (pre_rms_db - 12.0).abs() < 0.05,
            "unexpected pre-retune steady-state gain: {pre_rms_db} dB"
        );

        // Retune +12.0 dB -> +12.5 dB.
        let mut next = cfg;
        next.eq_channel_bands[0][0].gain_db = 12.5;
        live.publish(next).unwrap();

        // Check is_settled is false mid-ramp.
        let mut mid = make_block(72000, 64);
        p.process(&mut mid).unwrap();
        assert!(
            !p.is_settled(),
            "Processor::is_settled should be false while biquad parameter ramp is active"
        );

        let mut post = make_block(72064, 48000 - 64);
        p.process(&mut post).unwrap();
        assert!(p.is_settled());

        let mut full_post = Vec::with_capacity(48000 * 2);
        full_post.extend_from_slice(&mid);
        full_post.extend_from_slice(&post);

        let mut min_post_db = f64::INFINITY;
        let mut max_post_db = f64::NEG_INFINITY;
        let mut prev_db = pre_rms_db;
        for w in 0..(48000 / 800) {
            let db = rms_db(&full_post, w * 800, 800);
            min_post_db = min_post_db.min(db);
            max_post_db = max_post_db.max(db);
            assert!(
                db >= prev_db - 0.05,
                "non-monotonic RMS dip at window {w}: prev={prev_db:.3} dB, cur={db:.3} dB"
            );
            prev_db = db;
        }
        assert!(
            min_post_db >= pre_rms_db - 0.05,
            "post-update RMS dipped below steady state: pre={pre_rms_db:.3} dB, min={min_post_db:.3} dB"
        );
        assert!(
            max_post_db <= 12.5 + 0.5,
            "post-update RMS overshot target by >0.5 dB: max={max_post_db:.3} dB"
        );
        let settled_db = rms_db(&full_post, 48000 - 800, 800);
        assert!(
            (settled_db - 12.5).abs() < 0.05,
            "post-update RMS did not settle at +12.5 dB: {settled_db:.3} dB"
        );
    }

    #[test]
    fn live_eq_preamp_only_change_ramps_smoothly_without_resetting_biquad_states() {
        let mut cfg = Config {
            channels: 2,
            sample_rate: 48000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_preamp_db: 0.0,
            ..Config::default()
        };
        cfg.eq_channel_counts[0] = 1;
        cfg.eq_channel_bands[0][0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 60.0,
            gain_db: 12.0,
            q: 10.0,
        };

        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        let make_block = |start: usize, frames: usize| -> Vec<f32> {
            let mut buf = vec![0.0_f32; frames * 2];
            for f in 0..frames {
                let t = (start + f) as f64 / 48000.0;
                let s = (0.1 * (std::f64::consts::TAU * 60.0 * t).sin()) as f32;
                buf[f * 2] = s;
                buf[f * 2 + 1] = s;
            }
            buf
        };

        let mut warm = make_block(0, 72000);
        p.process(&mut warm).unwrap();

        // Change only eq_preamp_db from 0.0 dB to -3.0 dB.
        let mut next = cfg;
        next.eq_preamp_db = -3.0;
        live.publish(next).unwrap();

        let mut mid = make_block(72000, 64);
        p.process(&mut mid).unwrap();
        assert!(
            !p.is_settled(),
            "Processor::is_settled should be false during preamp ramp"
        );

        let mut rest = make_block(72064, 24000 - 64);
        p.process(&mut rest).unwrap();
        assert!(p.is_settled());

        let mut full = Vec::with_capacity(24000 * 2);
        full.extend_from_slice(&mid);
        full.extend_from_slice(&rest);

        // Channel L should transition cleanly from +12 dB to +9 dB without any cold-reset dropout.
        let rms_db = |samples: &[f32], start_f: usize, len_f: usize| -> f64 {
            let mut sum_sq = 0.0_f64;
            for f in start_f..(start_f + len_f) {
                let v = samples[f * 2] as f64;
                sum_sq += v * v;
            }
            let rms = (sum_sq / len_f as f64).sqrt();
            20.0 * (rms / (0.1 / std::f64::consts::SQRT_2)).log10()
        };

        for w in 0..(24000 / 800) {
            let db = rms_db(&full, w * 800, 800);
            assert!(
                (8.9..=12.1).contains(&db),
                "preamp-only change caused biquad reset transient at window {w}: {db:.3} dB"
            );
        }
        let final_db = rms_db(&full, 24000 - 800, 800);
        assert!(
            (final_db - 9.0).abs() < 0.05,
            "expected +9.0 dB after -3 dB preamp change, got {final_db:.3} dB"
        );
    }

    #[test]
    fn live_eq_all_seven_filter_types_stay_stable_and_finite_during_parameter_ramps() {
        let all_types = [
            EQ_FILTER_PK,
            EQ_FILTER_LS,
            EQ_FILTER_HS,
            EQ_FILTER_LP,
            EQ_FILTER_HP,
            EQ_FILTER_NO,
            EQ_FILTER_AP,
        ];
        // Sweep across validated ranges (10..=23900 Hz, -24..=24 dB, 0.1..=30.0 Q)
        // using in-place retune steps and verify every sample remains finite and bounded.
        let steps: &[(f64, f64, f64)] = &[
            (10.0, -24.0, 0.1),
            (14.0, -12.0, 0.2),
            (20.0, 0.0, 0.4),
            (1000.0, 12.0, 10.0),
            (1400.0, 24.0, 18.0),
            (18000.0, -18.0, 25.0),
            (23900.0, 24.0, 30.0),
            (17000.0, 6.0, 16.0),
        ];

        for &ftype in &all_types {
            let mut cfg = Config {
                channels: 1,
                sample_rate: 48000,
                master: 1.0,
                limiter: 0,
                lookahead_frames: 0,
                eq_enabled: 1,
                eq_global_count: 1,
                ..Config::default()
            };
            cfg.eq_global_bands[0] = EqBand {
                enabled: 1,
                filter_type: ftype,
                frequency_hz: steps[0].0,
                gain_db: steps[0].1,
                q: steps[0].2,
            };
            let mut p = Processor::new(cfg).unwrap();
            let live = p.attach_live_control();

            let mut frame_cursor = 0usize;
            for &(freq, gain, q) in &steps[1..] {
                cfg.eq_global_bands[0].frequency_hz = freq;
                cfg.eq_global_bands[0].gain_db = gain;
                cfg.eq_global_bands[0].q = q;
                live.publish(cfg).unwrap();

                let mut block = vec![0.0_f32; 512];
                for (i, sample) in block.iter_mut().enumerate() {
                    let t = (frame_cursor + i) as f64 / 48000.0;
                    *sample = (0.05
                        * ((std::f64::consts::TAU * 80.0 * t).sin()
                            + (std::f64::consts::TAU * 1500.0 * t).sin()
                            + (std::f64::consts::TAU * 12000.0 * t).sin()))
                        as f32;
                }
                p.process(&mut block).unwrap();
                frame_cursor += 512;

                for (i, &s) in block.iter().enumerate() {
                    assert!(
                        s.is_finite() && s.abs() < 1e4,
                        "unstable/non-finite output for filter_type={ftype} at step ({freq}, {gain}, {q}), sample {i}: {s}"
                    );
                }
                assert!(
                    p.is_settled(),
                    "filter_type={ftype} did not settle within 512 frames after retune to ({freq}, {gain}, {q})"
                );
            }
        }
    }

    #[test]
    fn live_eq_full_bypass_applies_immediately_and_is_settled() {
        let mut cfg = Config {
            channels: 2,
            sample_rate: 48000,
            bypass: 1,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_preamp_db: 0.0,
            ..Config::default()
        };
        cfg.eq_channel_counts[0] = 1;
        cfg.eq_channel_bands[0][0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 60.0,
            gain_db: 6.0,
            q: 4.0,
        };
        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();

        let mut next = cfg;
        next.eq_preamp_db = -6.0;
        next.eq_channel_bands[0][0].gain_db = 9.0;
        next.eq_channel_counts[1] = 1;
        next.eq_channel_bands[1][0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_LP,
            frequency_hz: 2000.0,
            gain_db: 0.0,
            q: 0.707,
        };
        live.publish(next).unwrap();

        let mut blk = vec![0.25_f32; 4 * 2];
        p.process(&mut blk).unwrap();
        assert!(
            p.is_settled(),
            "Full-bypass live EQ update must apply immediately without ramping or crossfading"
        );
    }

    #[test]
    fn soa_eq_block_matches_scalar_reference_across_12_and_16_channels_and_mixed_counts() {
        for &channels in &[12u32, 16u32] {
            let ch_n = channels as usize;
            let mut cfg = Config {
                channels,
                sample_rate: 48000,
                limiter: 0,
                eq_enabled: 1,
                eq_preamp_db: -2.25,
                eq_global_count: 2,
                ..Config::default()
            };
            cfg.eq_global_bands[0] = EqBand {
                enabled: 1,
                filter_type: EQ_FILTER_PK,
                frequency_hz: 1000.0,
                gain_db: 3.5,
                q: 1.4,
            };
            cfg.eq_global_bands[1] = EqBand {
                enabled: 0, // disabled band should be skipped cleanly
                filter_type: EQ_FILTER_HS,
                frequency_hz: 8000.0,
                gain_db: 6.0,
                q: 0.7,
            };
            for ch in 0..ch_n {
                // Deliberately vary per-channel counts including 0-stage channels when global is 0
                let count = (ch * 3) % 7;
                cfg.eq_channel_counts[ch] = count as u32;
                for (b, band) in cfg.eq_channel_bands[ch].iter_mut().enumerate().take(count) {
                    *band = EqBand {
                        enabled: 1,
                        filter_type: ((ch + b) as u32) % 7,
                        frequency_hz: 120.0 * 1.45_f64.powi(b as i32),
                        gain_db: if (ch + b) % 2 == 0 { 2.0 } else { -2.5 },
                        q: 0.9 + 0.3 * b as f64,
                    };
                }
            }

            let frames = 480usize;
            let mut seed = 0x55aa_1234_9876_fedcu64 ^ channels as u64;
            let mut input = vec![0.0_f64; frames * ch_n];
            for (i, sample) in input.iter_mut().enumerate() {
                if i >= 400 * ch_n {
                    // Drive decay toward the 1e-30 denormal flush threshold
                    *sample = 0.0;
                } else {
                    seed = seed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    let u = ((seed >> 33) as f64) / ((1u64 << 31) as f64) * 2.0 - 1.0;
                    *sample = 0.4 * u;
                }
            }

            let mut block_bank = EqBank::new_empty(ch_n);
            block_bank.configure_from(&cfg);
            let mut scalar_bank = EqBank::new_empty(ch_n);
            scalar_bank.configure_from(&cfg);

            let mut block_out = input.clone();
            block_bank.process_block(&mut block_out, frames);

            let mut scalar_out = input.clone();
            for frame in scalar_out.chunks_exact_mut(ch_n) {
                for (ch, sample) in frame.iter_mut().enumerate() {
                    *sample = scalar_bank.process_sample(ch, *sample);
                }
            }

            for (idx, (&a, &b)) in block_out.iter().zip(scalar_out.iter()).enumerate() {
                assert_eq!(
                    a.to_bits(),
                    b.to_bits(),
                    "EqBank block vs scalar mismatch at ch={channels} idx={idx}: {a} vs {b}"
                );
            }

            // Also verify mixed-count config with 0 global bands (some channels have 0 total stages)
            let mut mixed_cfg = cfg;
            mixed_cfg.eq_global_count = 0;
            mixed_cfg.eq_preamp_db = 0.0;
            mixed_cfg.limiter = 1;
            mixed_cfg.lookahead_frames = 48;
            for ch in 0..ch_n {
                mixed_cfg.delay_frames[ch] = ((ch * 5) % 23) as u32;
                mixed_cfg.trim[ch] = 0.85 + 0.02 * ch as f64;
            }
            let f32_input: Vec<f32> = input.iter().map(|&x| x as f32).collect();
            let mut p_block = Processor::new(mixed_cfg).unwrap();
            let mut p_single = Processor::new(mixed_cfg).unwrap();

            let mut out_block = f32_input.clone();
            p_block.process(&mut out_block).unwrap();

            let mut out_single = f32_input.clone();
            for frame in out_single.chunks_exact_mut(ch_n) {
                p_single.process(frame).unwrap();
            }

            for (idx, (&a, &b)) in out_block.iter().zip(out_single.iter()).enumerate() {
                assert_eq!(
                    a.to_bits(),
                    b.to_bits(),
                    "Processor tiled vs single-frame mismatch at ch={channels} idx={idx}: {a} vs {b}"
                );
            }
        }
    }

    #[test]
    fn soa_eq_crossfade_and_queued_update_match_scalar_path() {
        let channels = 12usize;
        let mut cfg0 = Config {
            channels: channels as u32,
            sample_rate: 48000,
            limiter: 1,
            lookahead_frames: 48,
            eq_enabled: 1,
            eq_global_count: 2,
            ..Config::default()
        };
        cfg0.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 500.0,
            gain_db: 3.0,
            q: 1.2,
        };
        cfg0.eq_global_bands[1] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_LS,
            frequency_hz: 180.0,
            gain_db: -2.0,
            q: 0.707,
        };

        let mut cfg1 = cfg0;
        cfg1.eq_global_bands[0].gain_db = -4.0;
        cfg1.eq_channel_counts[3] = 2;
        cfg1.eq_channel_bands[3][0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_HS,
            frequency_hz: 6000.0,
            gain_db: 3.0,
            q: 0.8,
        };
        cfg1.eq_channel_bands[3][1] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_NO,
            frequency_hz: 2400.0,
            gain_db: 0.0,
            q: 4.0,
        };

        let mut cfg2 = cfg1;
        cfg2.eq_preamp_db = -1.5;
        cfg2.eq_global_bands[1].gain_db = 4.0;

        let mut p_block = Processor::new(cfg0).unwrap();
        let ctrl_block = p_block.attach_live_control();
        let mut p_single = Processor::new(cfg0).unwrap();
        let ctrl_single = p_single.attach_live_control();

        let make_block = |offset: usize, frames: usize| -> Vec<f32> {
            (0..frames * channels)
                .map(|i| {
                    let f = offset + i / channels;
                    let ch = i % channels;
                    (0.35
                        * (std::f64::consts::TAU * (310.0 + 41.0 * ch as f64) * f as f64 / 48000.0)
                            .sin()) as f32
                })
                .collect()
        };

        // Block 0: steady-state EQ (tiled path)
        let mut b0 = make_block(0, 480);
        let mut s0 = b0.clone();
        p_block.process(&mut b0).unwrap();
        for frame in s0.chunks_exact_mut(channels) {
            p_single.process(frame).unwrap();
        }
        assert_eq!(b0, s0);

        // Trigger crossfade to cfg1, then immediately queue cfg2 mid-crossfade
        ctrl_block.publish(cfg1).unwrap();
        ctrl_single.publish(cfg1).unwrap();
        let mut b1 = make_block(480, 100);
        let mut s1 = b1.clone();
        p_block.process(&mut b1).unwrap();
        for frame in s1.chunks_exact_mut(channels) {
            p_single.process(frame).unwrap();
        }
        assert_eq!(b1, s1);

        // Queue cfg2 while xfade_left > 0 (sets has_pending = true)
        ctrl_block.publish(cfg2).unwrap();
        ctrl_single.publish(cfg2).unwrap();
        let mut b2 = make_block(580, 480);
        let mut s2 = b2.clone();
        p_block.process(&mut b2).unwrap();
        for frame in s2.chunks_exact_mut(channels) {
            p_single.process(frame).unwrap();
        }
        assert_eq!(b2, s2);

        // Block 3: back in steady-state tiled EQ with cfg2
        let mut b3 = make_block(1060, 480);
        let mut s3 = b3.clone();
        p_block.process(&mut b3).unwrap();
        for frame in s3.chunks_exact_mut(channels) {
            p_single.process(frame).unwrap();
        }
        assert_eq!(b3, s3);
    }

    #[test]
    fn metered_no_limiter_and_ring_wraparound_preserve_exact_output_and_peaks() {
        let _guard = GAIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::limiter_control::set_gain(0.0);
        // 1) limiter == 0 && meter.is_some() must still compute scalar peak for pre_peak/peak_hold
        let channels = 12usize;
        let mut cfg_nolim = Config {
            channels: channels as u32,
            sample_rate: 48000,
            limiter: 0,
            lookahead_frames: 0,
            master: 1.0,
            eq_enabled: 1,
            eq_preamp_db: 0.0,
            eq_global_count: 1,
            ..Config::default()
        };
        cfg_nolim.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 1000.0,
            gain_db: 0.0,
            q: 1.0,
        };
        let mut p_meter = Processor::new(cfg_nolim).unwrap();
        let meter = Arc::new(crate::limiter_control::Meter::default());
        p_meter.meter = Some(Arc::clone(&meter));
        let mut block = vec![0.25_f32; 480 * channels];
        for _ in 0..10 {
            block.fill(0.25_f32);
            p_meter.process(&mut block).unwrap();
        }
        let pre = f64::from_bits(meter.pre.load(Relaxed));
        let hold = f64::from_bits(meter.hold.load(Relaxed));
        assert!(
            (pre - 0.25).abs() < 1e-6 && (hold - 0.25).abs() < 1e-6,
            "metered limiter==0 mode must preserve pre_peak and peak_hold: pre={pre} hold={hold}"
        );

        // 2) True-peak (lookahead=48) and sample-peak (lookahead=4) ring wrap-around parity
        for &lookahead in &[48u32, 4u32] {
            let mut cfg = Config {
                channels: 16,
                sample_rate: 48000,
                limiter: 1,
                lookahead_frames: lookahead,
                ceiling: 0.85,
                release_ms: 25.0,
                eq_enabled: 1,
                eq_global_count: 2,
                ..Config::default()
            };
            cfg.eq_global_bands[0] = EqBand {
                enabled: 1,
                filter_type: EQ_FILTER_PK,
                frequency_hz: 800.0,
                gain_db: 2.0,
                q: 1.0,
            };
            cfg.eq_global_bands[1] = EqBand {
                enabled: 1,
                filter_type: EQ_FILTER_HP,
                frequency_hz: 40.0,
                gain_db: 0.0,
                q: 0.707,
            };
            let wrap_ch = 16usize;
            for (ch, delay) in cfg.delay_frames.iter_mut().enumerate().take(wrap_ch) {
                *delay = ((ch * 3) % 19) as u32;
            }
            let mut p_block = Processor::new(cfg).unwrap();
            let mut p_single = Processor::new(cfg).unwrap();

            // Process 12 blocks (5760 frames) to wrap delay, pending, and peaks rings many times
            for blk in 0..12usize {
                let mut b_buf = vec![0.0_f32; 480 * wrap_ch];
                for f in 0..480 {
                    let t = (blk * 480 + f) as f64 / 48000.0;
                    for ch in 0..wrap_ch {
                        b_buf[f * wrap_ch + ch] = (0.65
                            * (std::f64::consts::TAU * (440.0 + 23.0 * ch as f64) * t).sin())
                            as f32;
                    }
                }
                let mut s_buf = b_buf.clone();
                p_block.process(&mut b_buf).unwrap();
                for frame in s_buf.chunks_exact_mut(wrap_ch) {
                    p_single.process(frame).unwrap();
                }
                for (i, (&a, &b)) in b_buf.iter().zip(s_buf.iter()).enumerate() {
                    assert_eq!(
                        a.to_bits(),
                        b.to_bits(),
                        "ring wrap-around mismatch lookahead={lookahead} blk={blk} i={i}: {a} vs {b}"
                    );
                }
            }
        }
    }

    #[test]
    fn prevalidation_rejects_invalid_and_overflow_samples_across_channels_without_mutation() {
        let mut cfg = Config {
            channels: 16,
            sample_rate: 48000,
            limiter: 1,
            lookahead_frames: 48,
            master: 1.0,
            eq_enabled: 1,
            eq_global_count: 1,
            ..Config::default()
        };
        cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 1000.0,
            gain_db: 1.5,
            q: 1.0,
        };
        for (ch, trim) in cfg.trim.iter_mut().enumerate().take(16) {
            *trim = if ch == 11 { 2.0 } else { 0.5 };
        }
        let mut p = Processor::new(cfg).unwrap();

        for (bad_ch, bad_val) in [
            (0usize, f32::NAN),
            (7, f32::INFINITY),
            (15, f32::NEG_INFINITY),
            (11, f32::MAX), // overflows only on channel 11 where trim == 2.0
        ] {
            let mut pcm = vec![0.1_f32; 480 * 16];
            pcm[123 * 16 + bad_ch] = bad_val;
            let before_bits: Vec<u32> = pcm.iter().map(|s| s.to_bits()).collect();
            let err = p.process(&mut pcm).unwrap_err();
            assert_eq!(err, "Invalid output sample");
            let after_bits: Vec<u32> = pcm.iter().map(|s| s.to_bits()).collect();
            assert_eq!(before_bits, after_bits, "PCM mutated on rejected block");
            assert_eq!(p.frame, 0, "frame counter advanced on rejected block");
            assert!(!p.has_input, "has_input mutated on rejected block");
        }
    }

    #[test]
    fn soa_eq_sparse_and_hybrid_dense_sparse_match_scalar_reference() {
        let cases: &[(&str, usize, usize, f64, usize, usize)] = &[
            ("sparse_1ch_no_preamp", 0, 0, 0.0, 0, 1),
            ("sparse_1ch_with_preamp", 0, 5, -1.5, 0, 1),
            ("hybrid_global8_plus_1ch", 8, 3, -1.0, 8, 1),
        ];
        for &(name, global_count, target_ch, preamp_db, expected_dense, expected_sparse) in cases {
            let channels = 16usize;
            let mut cfg = Config {
                channels: channels as u32,
                sample_rate: 48000,
                limiter: 0,
                lookahead_frames: 0,
                master: 1.05,
                eq_enabled: 1,
                eq_preamp_db: preamp_db,
                eq_global_count: global_count as u32,
                ..Config::default()
            };
            for (i, band) in cfg
                .eq_global_bands
                .iter_mut()
                .enumerate()
                .take(global_count)
            {
                *band = EqBand {
                    enabled: 1,
                    filter_type: (i as u32) % 7,
                    frequency_hz: 80.0 * 1.35_f64.powi(i as i32),
                    gain_db: if i % 2 == 0 { 2.5 } else { -2.0 },
                    q: 1.2 + 0.2 * i as f64,
                };
            }
            cfg.eq_channel_counts[target_ch] = MAX_EQ_BANDS as u32;
            for (b, band) in cfg.eq_channel_bands[target_ch].iter_mut().enumerate() {
                *band = EqBand {
                    enabled: 1,
                    filter_type: ((target_ch + b) as u32) % 7,
                    frequency_hz: 100.0 * 1.26_f64.powi(b as i32),
                    gain_db: if b % 2 == 0 { 2.0 } else { -1.8 },
                    q: 1.4 + 0.15 * b as f64,
                };
            }
            for (ch, trim) in cfg.trim.iter_mut().enumerate().take(channels) {
                *trim = 0.9 + 0.01 * ch as f64;
            }

            let mut p = Processor::new(cfg).unwrap();
            assert_eq!(
                p.eq.active_bank.dense_stages, expected_dense,
                "{name}: unexpected dense_stages"
            );
            assert_eq!(
                p.eq.active_bank.sparse_channel_count, expected_sparse,
                "{name}: unexpected sparse_channel_count"
            );

            let mut ref_bank = EqBank::new_empty(channels);
            ref_bank.configure_from(&cfg);

            let frames = 480usize;
            let mut pcm = vec![0.0_f32; frames * channels];
            for f in 0..frames {
                for ch in 0..channels {
                    let t = f as f64 / 48000.0;
                    pcm[f * channels + ch] = (0.3
                        * (std::f64::consts::TAU * (180.0 + 41.0 * ch as f64) * t).sin())
                        as f32;
                }
            }
            let mut expected = pcm.clone();
            for f in 0..frames {
                for ch in 0..channels {
                    let gain = cfg.master * cfg.trim[ch];
                    let y = ref_bank.process_sample(ch, expected[f * channels + ch] as f64 * gain);
                    expected[f * channels + ch] = if y.is_finite() {
                        y.clamp(-(f32::MAX as f64), f32::MAX as f64) as f32
                    } else {
                        0.0
                    };
                }
            }

            p.process(&mut pcm).unwrap();
            assert!(
                p.eq.active_bank.has_history,
                "{name}: process_block must mark active EQ bank as having history"
            );
            for (i, (&actual, &exp)) in pcm.iter().zip(expected.iter()).enumerate() {
                assert_eq!(
                    actual.to_bits(),
                    exp.to_bits(),
                    "{name}: bit mismatch at sample {i}: actual={actual} expected={exp}"
                );
            }
        }
    }

    #[test]
    fn eq_history_aware_tail_bounds_unprimed_pending_and_drains_primed_banks() {
        let mut cfg = Config {
            channels: 1,
            sample_rate: 48000,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_global_count: 1,
            ..Config::default()
        };
        cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_LP,
            frequency_hz: 1000.0,
            gain_db: 0.0,
            q: 0.707,
        };
        let lp1k_tail = cfg.eq_tail_frames() as usize;

        let mut lp2k = cfg;
        lp2k.eq_global_bands[0].frequency_hz = 2000.0;
        let lp2k_tail = lp2k.eq_tail_frames() as usize;

        let mut resonant = lp2k;
        resonant.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_LP,
            frequency_hz: 30.0,
            gain_db: 0.0,
            q: 10.0,
        };
        let resonant_tail = resonant.eq_tail_frames() as usize;
        assert!(resonant_tail > lp1k_tail && resonant_tail <= MAX_EQ_TAIL_FRAMES as usize);

        // 1) Resonant config queued as pending during an in-flight crossfade has processed
        // zero input and must not inflate drain tail.
        let mut p = Processor::new(cfg).unwrap();
        let live = p.attach_live_control();
        let mut warmup = vec![0.0_f32; 64];
        p.process(&mut warmup).unwrap();
        live.publish(lp2k).unwrap();
        let mut mid = vec![0.0_f32; 64];
        p.process(&mut mid).unwrap();
        live.publish(resonant).unwrap();
        let mut one_zero = [0.0_f32; 1];
        p.process(&mut one_zero).unwrap();
        let mut impulse = [1.0_f32; 1];
        p.process(&mut impulse).unwrap();

        p.finish();
        let mut tail = vec![0.0_f32; lp1k_tail + 64];
        let drained = p.drain(&mut tail).unwrap();
        assert_eq!(drained, lp1k_tail);
        assert_eq!(p.drain(&mut tail).unwrap(), 0);
        assert!(
            tail[drained - 1].abs() > 0.0 && tail[drained - 1].abs() < 1e-5,
            "expected final drained sample to be nonzero and decayed, got {}",
            tail[drained - 1]
        );

        // 2) Resonant pending bank promoted at the very end of finish_frame() before
        // processing any input also has no history and must not add silent drain.
        let mut p_boundary = Processor::new(cfg).unwrap();
        let live_boundary = p_boundary.attach_live_control();
        let mut w = vec![0.0_f32; 16];
        p_boundary.process(&mut w).unwrap();
        live_boundary.publish(lp2k).unwrap();
        let mut first_half = vec![0.0_f32; 64];
        p_boundary.process(&mut first_half).unwrap();
        live_boundary.publish(resonant).unwrap();
        let mut rest = vec![0.0_f32; (XFADE_FRAMES - 64) as usize];
        *rest.last_mut().unwrap() = 1.0;
        p_boundary.process(&mut rest).unwrap();

        p_boundary.finish();
        let mut boundary_tail = vec![0.0_f32; lp2k_tail + 64];
        let boundary_drained = p_boundary.drain(&mut boundary_tail).unwrap();
        assert_eq!(boundary_drained, lp2k_tail);
        assert_eq!(p_boundary.drain(&mut boundary_tail).unwrap(), 0);
        assert!(
            boundary_tail[boundary_drained - 1].abs() > 0.0
                && boundary_tail[boundary_drained - 1].abs() < 1e-5,
            "expected final boundary drained sample to be nonzero and decayed, got {}",
            boundary_tail[boundary_drained - 1]
        );

        // 3) Once a promoted resonant bank processes real input, its full tail drains.
        let mut p_primed = Processor::new(cfg).unwrap();
        let live_primed = p_primed.attach_live_control();
        let mut wp = vec![0.0_f32; 16];
        p_primed.process(&mut wp).unwrap();
        live_primed.publish(lp2k).unwrap();
        let mut fh = vec![0.0_f32; 64];
        p_primed.process(&mut fh).unwrap();
        live_primed.publish(resonant).unwrap();
        let mut finish_first = vec![0.0_f32; (XFADE_FRAMES - 64) as usize];
        p_primed.process(&mut finish_first).unwrap();
        let mut excite = [1.0_f32; 1];
        p_primed.process(&mut excite).unwrap();

        p_primed.finish();
        let mut primed_tail = vec![0.0_f32; resonant_tail + 64];
        let primed_drained = p_primed.drain(&mut primed_tail).unwrap();
        assert_eq!(primed_drained, resonant_tail);
        assert_eq!(p_primed.drain(&mut primed_tail).unwrap(), 0);
        assert!(
            primed_tail[primed_drained - 1] != 0.0,
            "expected final drained sample of primed resonant bank to be nonzero"
        );

        // 4) An active resonant bank WITH history while a pending config is queued drains
        // only through its actual nonzero crossfade contribution window.
        let mut p_active_res = Processor::new(cfg).unwrap();
        let live_active_res = p_active_res.attach_live_control();
        let mut wa = vec![0.0_f32; 16];
        p_active_res.process(&mut wa).unwrap();
        live_active_res.publish(resonant).unwrap();
        let mut excite_res = vec![0.0_f32; 64];
        excite_res[0] = 1.0;
        p_active_res.process(&mut excite_res).unwrap();
        live_active_res.publish(lp2k).unwrap();
        let mut one_frame = [0.0_f32; 1];
        p_active_res.process(&mut one_frame).unwrap();

        p_active_res.finish();
        let expected_window = ((XFADE_FRAMES - 64 - 1) + (XFADE_FRAMES - 1)) as usize;
        let mut window_tail = vec![0.0_f32; expected_window + 64];
        let window_drained = p_active_res.drain(&mut window_tail).unwrap();
        assert_eq!(window_drained, expected_window);
        assert_eq!(p_active_res.drain(&mut window_tail).unwrap(), 0);
        assert!(
            window_tail[window_drained - 1].abs() > 0.0,
            "expected final sample of active resonant crossfade window to be nonzero, got {}",
            window_tail[window_drained - 1]
        );
    }

    #[test]
    fn soa_steady_state_and_channel_local_ramps_crossfades_preserve_exact_state_continuity_vs_scalar()
     {
        for &(name, global_count, expected_dense, expected_sparse) in &[
            ("dense_hybrid_16ch", 4usize, 4usize, 1usize),
            ("sparse_only_16ch", 0usize, 0usize, 2usize),
        ] {
            let channels = 16usize;
            let mut cfg0 = Config {
                channels: channels as u32,
                sample_rate: 48000,
                master: 1.0,
                limiter: 0,
                lookahead_frames: 0,
                eq_enabled: 1,
                eq_preamp_db: -1.0,
                eq_global_count: global_count as u32,
                ..Config::default()
            };
            for (i, band) in cfg0
                .eq_global_bands
                .iter_mut()
                .enumerate()
                .take(global_count)
            {
                *band = EqBand {
                    enabled: 1,
                    filter_type: (i as u32) % 7,
                    frequency_hz: 90.0 * 1.6_f64.powi(i as i32),
                    gain_db: if i % 2 == 0 { 3.0 } else { -2.5 },
                    q: 1.1 + 0.3 * i as f64,
                };
            }
            if global_count > 0 {
                cfg0.eq_channel_counts[3] = 2;
                cfg0.eq_channel_bands[3][0] = EqBand {
                    enabled: 1,
                    filter_type: EQ_FILTER_PK,
                    frequency_hz: 60.0,
                    gain_db: 12.0,
                    q: 10.0,
                };
                cfg0.eq_channel_bands[3][1] = EqBand {
                    enabled: 1,
                    filter_type: EQ_FILTER_HS,
                    frequency_hz: 6500.0,
                    gain_db: 2.5,
                    q: 0.8,
                };
            } else {
                for &ch in &[2usize, 7usize] {
                    cfg0.eq_channel_counts[ch] = 3;
                    cfg0.eq_channel_bands[ch][0] = EqBand {
                        enabled: 1,
                        filter_type: EQ_FILTER_PK,
                        frequency_hz: 60.0,
                        gain_db: 12.0,
                        q: 10.0,
                    };
                    cfg0.eq_channel_bands[ch][1] = EqBand {
                        enabled: 1,
                        filter_type: EQ_FILTER_LS,
                        frequency_hz: 160.0,
                        gain_db: -3.0,
                        q: 0.707,
                    };
                    cfg0.eq_channel_bands[ch][2] = EqBand {
                        enabled: 1,
                        filter_type: EQ_FILTER_NO,
                        frequency_hz: 2400.0,
                        gain_db: 0.0,
                        q: 3.5,
                    };
                }
            }

            let edit_ch = if global_count > 0 { 3usize } else { 2usize };

            // In-place retune to 0 dB + preamp ramp (exercises warm state_decay_frames + ramp)
            let mut cfg_retune = cfg0;
            cfg_retune.eq_preamp_db = -2.5;
            cfg_retune.eq_channel_bands[edit_ch][0].gain_db = 0.0;
            cfg_retune.eq_channel_bands[edit_ch][0].frequency_hz = 72.0;

            // Structural change on edit_ch (adds a band and switches filter type)
            let mut cfg_struct = cfg_retune;
            cfg_struct.eq_channel_counts[edit_ch] += 1;
            let added_idx = (cfg_struct.eq_channel_counts[edit_ch] - 1) as usize;
            cfg_struct.eq_channel_bands[edit_ch][added_idx] = EqBand {
                enabled: 1,
                filter_type: EQ_FILTER_LP,
                frequency_hz: 3200.0,
                gain_db: 0.0,
                q: 0.707,
            };

            // Queued mid-crossfade in-place update on edit_ch
            let mut cfg_queued = cfg_struct;
            cfg_queued.eq_channel_bands[edit_ch][added_idx].frequency_hz = 3800.0;

            // Compare tiled EqState (process_steady_block when steady, process_sample when transitioning)
            // against a pure scalar EqState that ONLY calls process_sample + finish_frame.
            let mut eq_hybrid = EqState::new(&cfg0);
            let mut eq_scalar = EqState::new(&cfg0);
            assert_eq!(eq_hybrid.active_bank.dense_stages, expected_dense, "{name}");
            assert_eq!(
                eq_hybrid.active_bank.sparse_channel_count, expected_sparse,
                "{name}"
            );

            let make_f64_block = |offset: usize, frames: usize| -> Vec<f64> {
                (0..frames * channels)
                    .map(|i| {
                        let f = offset + i / channels;
                        let ch = i % channels;
                        let t = f as f64 / 48000.0;
                        0.25 * (std::f64::consts::TAU * (60.0 + 37.0 * ch as f64) * t).sin()
                    })
                    .collect()
            };

            let run_step = |eq_h: &mut EqState,
                            eq_s: &mut EqState,
                            offset: usize,
                            frames: usize,
                            label: &str| {
                let input = make_f64_block(offset, frames);
                let mut out_h = input.clone();
                for tile in out_h.chunks_mut(EQ_TILE_FRAMES * channels) {
                    let tf = tile.len() / channels;
                    if eq_h.is_steady_active() {
                        eq_h.process_steady_block(tile, tf);
                    } else {
                        for frame in tile.chunks_exact_mut(channels) {
                            for (ch, sample) in frame.iter_mut().enumerate() {
                                *sample = eq_h.process_sample(ch, *sample);
                            }
                            eq_h.finish_frame();
                        }
                    }
                }
                let mut out_s = input;
                for frame in out_s.chunks_exact_mut(channels) {
                    for (ch, sample) in frame.iter_mut().enumerate() {
                        *sample = eq_s.process_sample(ch, *sample);
                    }
                    eq_s.finish_frame();
                }
                for (i, (&a, &b)) in out_h.iter().zip(out_s.iter()).enumerate() {
                    assert_eq!(
                        a.to_bits(),
                        b.to_bits(),
                        "{name}/{label}: state continuity mismatch at sample {i}: {a} vs {b}"
                    );
                }
                assert_eq!(
                    eq_h.active_tail_frames(),
                    eq_s.active_tail_frames(),
                    "{name}/{label}: active_tail_frames mismatch"
                );
            };

            // Phase 1: steady-state SoA dense/sparse
            assert!(
                eq_hybrid.is_steady_active(),
                "{name}: expected steady start"
            );
            run_step(&mut eq_hybrid, &mut eq_scalar, 0, 480, "steady_initial");

            // Phase 2: in-place retune + preamp ramp -> settles mid-block back to steady-state SoA
            eq_hybrid.update(&cfg_retune, true);
            eq_scalar.update(&cfg_retune, true);
            assert!(
                !eq_hybrid.is_steady_active(),
                "{name}: expected channel-local path during ramp"
            );
            run_step(&mut eq_hybrid, &mut eq_scalar, 480, 480, "inplace_ramp");
            assert!(
                eq_hybrid.is_steady_active(),
                "{name}: expected return to steady SoA after ramp"
            );

            // Phase 3: steady-state SoA during state_decay_frames countdown
            run_step(
                &mut eq_hybrid,
                &mut eq_scalar,
                960,
                480,
                "steady_post_ramp_decay",
            );

            // Phase 4: structural crossfade on edit_ch + queued mid-crossfade update
            eq_hybrid.update(&cfg_struct, true);
            eq_scalar.update(&cfg_struct, true);
            assert!(
                !eq_hybrid.is_steady_active(),
                "{name}: expected channel-local path during structural xfade"
            );
            run_step(&mut eq_hybrid, &mut eq_scalar, 1440, 96, "xfade_part1");

            eq_hybrid.update(&cfg_queued, true);
            eq_scalar.update(&cfg_queued, true);
            run_step(
                &mut eq_hybrid,
                &mut eq_scalar,
                1536,
                640,
                "xfade_queued_to_steady",
            );
            assert!(
                eq_hybrid.is_steady_active(),
                "{name}: expected return to steady SoA after queued xfade"
            );

            // Phase 5: steady-state SoA after structural crossfade completes
            run_step(&mut eq_hybrid, &mut eq_scalar, 2176, 480, "steady_final");
        }
    }

    #[test]
    fn pre_delay_dsp_matches_between_delay_ring_and_non_delay_paths() {
        let make_signal = |frames: usize, start: usize| -> Vec<f32> {
            let mut buf = vec![0.0_f32; frames * 2];
            for f in 0..frames {
                let t = (start + f) as f64 / 48000.0;
                buf[f * 2] = (0.35 * (std::f64::consts::TAU * 440.0 * t).sin()) as f32;
                buf[f * 2 + 1] = (0.25 * (std::f64::consts::TAU * 1000.0 * t).cos()) as f32;
            }
            buf
        };
        let make_bank = |taps: &[f32]| -> Box<crate::convolution::ConvolverBank> {
            Box::new(
                crate::convolution::ConvolverBank::from_impulses(
                    &[Some(taps), Some(taps)],
                    true,
                    0.0,
                )
                .unwrap(),
            )
        };

        // 1. Steady convolution (EQ bypassed) + steady EQ + transitioning gain/EQ/convolution IR swap.
        let mut cfg = Config {
            channels: 2,
            sample_rate: 48000,
            master: 0.85,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_preamp_db: -1.5,
            ..Config::default()
        };
        cfg.trim[0] = 0.9;
        cfg.trim[1] = 1.1;
        cfg.eq_channel_counts[0] = 1;
        cfg.eq_channel_bands[0][0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 1000.0,
            gain_db: 3.0,
            q: 1.4,
        };

        let mut p_no_delay = Processor::new(cfg).unwrap();
        let mut p_delay_ring = Processor::new(cfg).unwrap();
        let _live = p_delay_ring.attach_live_control();
        assert!(p_no_delay.delay.is_empty());
        assert!(!p_delay_ring.delay.is_empty());

        // Phase A: steady_eq without convolution
        let mut a = make_signal(256, 0);
        let mut b = a.clone();
        p_no_delay.process(&mut a).unwrap();
        p_delay_ring.process(&mut b).unwrap();
        assert_eq!(
            a.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            b.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            "steady_eq mismatch between non-delay and delay-ring paths"
        );

        // Phase B: steady_conv with steady_eq
        let ir_a = [0.6_f32, -0.25_f32, 0.1_f32];
        p_no_delay.set_convolution(Some(make_bank(&ir_a))).unwrap();
        p_delay_ring
            .set_convolution(Some(make_bank(&ir_a)))
            .unwrap();
        let mut a = make_signal(256, 256);
        let mut b = a.clone();
        p_no_delay.process(&mut a).unwrap();
        p_delay_ring.process(&mut b).unwrap();
        assert_eq!(
            a.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            b.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            "steady_conv mismatch between non-delay and delay-ring paths"
        );

        // Phase C: non-steady fallback (master/trim ramp + EQ transition + conv_prev IR crossfade + partial conv_mix)
        let ir_b = [0.4_f32, 0.3_f32, -0.15_f32];
        for p in [&mut p_no_delay, &mut p_delay_ring] {
            p.current_master = 0.5;
            p.current_trim[0] = 0.5;
            p.current_trim[1] = 1.3;
            p.conv_prev = p.conv.replace(make_bank(&ir_b));
            p.conv_xfade_left = XFADE_FRAMES;
            p.conv_mix = 0.25;
            p.target_conv_mix = 0.75;
            let mut next_eq = cfg;
            next_eq.eq_preamp_db = 2.0;
            p.eq.update(&next_eq, true);
        }
        let mut a = make_signal(320, 512);
        let mut b = a.clone();
        p_no_delay.process(&mut a).unwrap();
        p_delay_ring.process(&mut b).unwrap();
        assert_eq!(
            a.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            b.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            "non-steady pre-delay DSP + conv crossfade mismatch between non-delay and delay-ring paths"
        );
    }

    #[test]
    fn bypass_warmup_zeroes_f32_overflow_while_active_path_clamps() {
        let cfg = Config {
            channels: 2,
            sample_rate: 48000,
            bypass: 1,
            master: 1.0,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_preamp_db: 12.0,
            ..Config::default()
        };

        // 1. Bypass warm-up with delay ring zeroes finite values exceeding f32::MAX.
        let mut p_bypass_delay = Processor::new(cfg).unwrap();
        let _live_delay = p_bypass_delay.attach_live_control();
        assert!(!p_bypass_delay.delay.is_empty());
        assert!(!p_bypass_delay.pending.is_empty());
        let mut raw_delay = [f32::MAX * 0.5, -f32::MAX * 0.5];
        let raw_delay_bits = raw_delay.map(f32::to_bits);
        p_bypass_delay.process(&mut raw_delay).unwrap();
        assert_eq!(raw_delay.map(f32::to_bits), raw_delay_bits);
        assert_eq!(&p_bypass_delay.delay[..2], &[0.0, 0.0]);
        assert_eq!(&p_bypass_delay.pending[..2], &[0.0, 0.0]);

        // 2. Bypass warm-up without delay ring also zeroes finite values exceeding f32::MAX.
        let mut p_bypass_nodelay = Processor::new(cfg).unwrap();
        let _live_nodelay = p_bypass_nodelay.attach_live_control();
        p_bypass_nodelay.delay.clear();
        let mut raw_nodelay = [f32::MAX * 0.5, -f32::MAX * 0.5];
        let raw_nodelay_bits = raw_nodelay.map(f32::to_bits);
        p_bypass_nodelay.process(&mut raw_nodelay).unwrap();
        assert_eq!(raw_nodelay.map(f32::to_bits), raw_nodelay_bits);
        assert_eq!(&p_bypass_nodelay.pending[..2], &[0.0, 0.0]);

        // 3. Active path clamps finite values exceeding f32::MAX to +/-f32::MAX (both steady_eq and non-steady, delay and non-delay).
        let active_cfg = Config { bypass: 0, ..cfg };
        for use_delay_ring in [false, true] {
            // steady_eq path
            let mut p_steady = Processor::new(active_cfg).unwrap();
            let _live_steady = use_delay_ring.then(|| p_steady.attach_live_control());
            let mut buf_steady = [f32::MAX * 0.5, -f32::MAX * 0.5];
            p_steady.process(&mut buf_steady).unwrap();
            assert_eq!(buf_steady, [f32::MAX, -f32::MAX]);

            // non-steady per-channel path (ramping master)
            let mut p_ramp = Processor::new(active_cfg).unwrap();
            let _live_ramp = use_delay_ring.then(|| p_ramp.attach_live_control());
            p_ramp.current_master = 0.99;
            let mut next_eq = active_cfg;
            next_eq.eq_preamp_db = 12.0;
            next_eq.eq_channel_counts[0] = 1;
            next_eq.eq_channel_bands[0][0] = EqBand {
                enabled: 1,
                filter_type: EQ_FILTER_PK,
                frequency_hz: 1000.0,
                gain_db: 0.5,
                q: 1.0,
            };
            p_ramp.eq.update(&next_eq, true);
            assert!(!p_ramp.eq.is_steady_active());
            let mut buf_ramp = [f32::MAX * 0.5, -f32::MAX * 0.5];
            p_ramp.process(&mut buf_ramp).unwrap();
            assert_eq!(buf_ramp, [f32::MAX, -f32::MAX]);
        }
    }
}
impl Default for Config {
    fn default() -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            version: CONFIG_ABI_VERSION,
            channels: 12,
            sample_rate: 48000,
            bypass: 0,
            limiter: 1,
            lookahead_frames: 48,
            reserved: 0,
            master: 1.,
            ceiling: 0.99,
            release_ms: 50.,
            trim: [1.; 32],
            delay_frames: [0; 32],
            eq_enabled: 0,
            eq_global_count: 0,
            eq_preamp_db: 0.0,
            eq_global_bands: [EqBand::default(); MAX_EQ_BANDS],
            eq_channel_counts: [0; 32],
            eq_channel_bands: [[EqBand::default(); MAX_EQ_BANDS]; 32],
            mute_mask: 0,
            invert_mask: 0,
        }
    }
}
impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.size as usize != std::mem::size_of::<Self>()
            || self.version != CONFIG_ABI_VERSION
            || self.reserved != 0
            || !(1..=32).contains(&self.channels)
            || self.sample_rate != 48000
            || self.bypass > 1
            || self.limiter > 1
            || !self.master.is_finite()
            || !(0.0..=16.0).contains(&self.master)
            || !self.ceiling.is_finite()
            || self.ceiling <= 0.
            || self.ceiling > 1.
            || !self.release_ms.is_finite()
            || !(0.0..=10000.0).contains(&self.release_ms)
            || self.lookahead_frames > 4800
            || self.eq_enabled > 1
            || self.eq_global_count as usize > MAX_EQ_BANDS
            || !self.eq_preamp_db.is_finite()
            || !(-24.0..=24.0).contains(&self.eq_preamp_db)
        {
            return Err("Invalid output DSP config".into());
        }
        for band in self
            .eq_global_bands
            .iter()
            .take(self.eq_global_count as usize)
        {
            band.validate()?;
        }
        for ch in 0..self.channels as usize {
            if !self.trim[ch].is_finite()
                || !(0.0..=16.0).contains(&self.trim[ch])
                || self.delay_frames[ch] > 48000
                || self.eq_channel_counts[ch] as usize > MAX_EQ_BANDS
            {
                return Err("Invalid channel DSP config".into());
            }
            for band in self.eq_channel_bands[ch]
                .iter()
                .take(self.eq_channel_counts[ch] as usize)
            {
                band.validate()?;
            }
        }
        Ok(())
    }
    pub fn eq_active(&self) -> bool {
        if self.eq_enabled == 0 {
            return false;
        }
        if self.eq_preamp_db != 0.0 {
            return true;
        }
        if self.eq_global_bands[..(self.eq_global_count as usize).min(MAX_EQ_BANDS)]
            .iter()
            .any(|b| b.enabled != 0)
        {
            return true;
        }
        let channels = (self.channels as usize).min(32);
        for ch in 0..channels {
            let count = (self.eq_channel_counts[ch] as usize).min(MAX_EQ_BANDS);
            if self.eq_channel_bands[ch][..count]
                .iter()
                .any(|b| b.enabled != 0)
            {
                return true;
            }
        }
        false
    }
    fn eq_config_equal(&self, other: &Self) -> bool {
        if self.eq_enabled != other.eq_enabled
            || self.eq_preamp_db.to_bits() != other.eq_preamp_db.to_bits()
            || self.eq_global_count != other.eq_global_count
        {
            return false;
        }
        let gcount = (self.eq_global_count as usize).min(MAX_EQ_BANDS);
        if self.eq_global_bands[..gcount] != other.eq_global_bands[..gcount] {
            return false;
        }
        let channels = (self.channels as usize).min(32);
        for ch in 0..channels {
            if self.eq_channel_counts[ch] != other.eq_channel_counts[ch] {
                return false;
            }
            let ccount = (self.eq_channel_counts[ch] as usize).min(MAX_EQ_BANDS);
            if self.eq_channel_bands[ch][..ccount] != other.eq_channel_bands[ch][..ccount] {
                return false;
            }
        }
        true
    }
    #[cfg(test)]
    fn eq_bank_tail_frames(&self) -> u32 {
        if self.eq_enabled == 0 {
            return 0;
        }
        let mut global_tail = 0u32;
        let gcount = (self.eq_global_count as usize).min(MAX_EQ_BANDS);
        for band in &self.eq_global_bands[..gcount] {
            global_tail = global_tail
                .saturating_add(band.tail_frames(self.sample_rate))
                .min(MAX_EQ_TAIL_FRAMES);
        }
        let mut max_ch_tail = 0u32;
        let channels = (self.channels as usize).min(32);
        for ch in 0..channels {
            let mut ch_tail = 0u32;
            let ccount = (self.eq_channel_counts[ch] as usize).min(MAX_EQ_BANDS);
            for band in &self.eq_channel_bands[ch][..ccount] {
                ch_tail = ch_tail
                    .saturating_add(band.tail_frames(self.sample_rate))
                    .min(MAX_EQ_TAIL_FRAMES);
            }
            max_ch_tail = max_ch_tail.max(ch_tail);
        }
        global_tail
            .saturating_add(max_ch_tail)
            .min(MAX_EQ_TAIL_FRAMES)
    }
    #[cfg(test)]
    pub fn eq_tail_frames(&self) -> u32 {
        if self.bypass != 0 {
            return 0;
        }
        self.eq_bank_tail_frames()
    }
    #[inline]
    pub fn is_muted(&self, ch: usize) -> bool {
        ch < 32 && (self.mute_mask & (1u32 << ch)) != 0
    }
    #[inline]
    pub fn is_inverted(&self, ch: usize) -> bool {
        ch < 32 && (self.invert_mask & (1u32 << ch)) != 0
    }
    #[inline]
    pub fn effective_trim(&self, ch: usize) -> f64 {
        if self.is_muted(ch) {
            0.0
        } else if self.is_inverted(ch) {
            -self.trim[ch]
        } else {
            self.trim[ch]
        }
    }
    pub fn neutral(&self) -> bool {
        self.master == 1.
            && self.limiter == 0
            && !self.eq_active()
            && (0..self.channels as usize).all(|c| {
                self.trim[c] == 1.
                    && self.delay_frames[c] == 0
                    && !self.is_muted(c)
                    && !self.is_inverted(c)
            })
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ConfigHeader {
    size: u32,
    version: u32,
}

/// Validates the fixed 8-byte `(size, version)` ABI header before copying a v3
/// `Config` across a C FFI boundary.
pub(crate) unsafe fn read_config_checked(config: *const Config) -> Result<Config, String> {
    if config.is_null() {
        return Err("Null output DSP config".into());
    }
    let header = unsafe { std::ptr::read_unaligned(config.cast::<ConfigHeader>()) };
    if header.size as usize != std::mem::size_of::<Config>() || header.version != CONFIG_ABI_VERSION
    {
        return Err("Unsupported output DSP config ABI".into());
    }
    Ok(unsafe { std::ptr::read_unaligned(config) })
}

/// Transient control payload for the in-pipeline speaker test generator.
/// Separate from `Config` ABI v3 so generator state is never persisted.
///
/// The generator is injected **pre-DSP** in `Processor::process` (before per-channel
/// `effective_trim` (`mute_mask`, `invert_mask`, `trim`), `delay_frames`, parametric EQ,
/// `master`, and the safety limiter):
/// - **Muted channel** (`mute_mask` bit set): `effective_trim == 0.0` silences the test
///   signal on the target channel with no bleed or rerouting to other channels.
/// - **Polarity-inverted channel** (`invert_mask` bit set): `effective_trim == -trim[ch]`
///   inverts the test signal 180° at the same calibrated magnitude (`level_dbfs * trim[ch]`).
/// - **Soloed channels** (ephemeral Solo sets `mute_mask` on non-soloed channels and clears
///   it on soloed channels): testing a soloed channel plays at its calibrated level
///   (overriding persisted mute on that channel); testing a non-soloed channel is silenced
///   without bleeding into soloed channels.
/// - **Global DSP bypass** (`Config.bypass != 0`): test signal playback is blocked while
///   bypass is active so normal bit-exact program-audio bypass semantics are preserved.
///   Entering global bypass mid-tone smoothly fades the test signal out via the wet path
///   (still honoring `mute_mask`, `trim`, and the limiter) without leaking generated audio
///   into the dry bypass mix, and restores dry program audio.
/// - **Safety**: the `-6.0 dBFS` hard generator ceiling is enforced on all generated audio,
///   and while `Config.bypass == 0` the downstream safety limiter (when enabled) remains
///   active on generated audio.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TestSignalConfig {
    pub size: u32,
    pub version: u32,
    pub active: u32,
    pub waveform: u32,
    pub channel: u32,
    pub reserved: u32,
    pub frequency_hz: f64,
    pub level_dbfs: f64,
}

impl Default for TestSignalConfig {
    fn default() -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            version: TEST_SIGNAL_ABI_VERSION,
            active: 0,
            waveform: TEST_SIGNAL_WAVEFORM_PINK,
            channel: 0,
            reserved: 0,
            frequency_hz: 1000.0,
            level_dbfs: TEST_SIGNAL_DEFAULT_LEVEL_DBFS,
        }
    }
}

impl TestSignalConfig {
    pub fn validate(&self, max_channels: u32) -> Result<(), String> {
        if self.size as usize != std::mem::size_of::<Self>()
            || self.version != TEST_SIGNAL_ABI_VERSION
        {
            return Err("Unsupported test signal config ABI".into());
        }
        if self.active > 1 {
            return Err("Invalid test signal active flag".into());
        }
        if self.active == 0 {
            return Ok(());
        }
        if self.waveform > TEST_SIGNAL_WAVEFORM_SINE {
            return Err("Invalid test signal waveform".into());
        }
        if max_channels == 0 || self.channel >= max_channels || self.channel >= 32 {
            return Err("Invalid test signal channel".into());
        }
        if !self.frequency_hz.is_finite()
            || !(TEST_SIGNAL_MIN_FREQ_HZ..=TEST_SIGNAL_MAX_FREQ_HZ).contains(&self.frequency_hz)
        {
            return Err("Invalid test signal frequency".into());
        }
        if !self.level_dbfs.is_finite()
            || !(TEST_SIGNAL_MIN_LEVEL_DBFS..=TEST_SIGNAL_MAX_LEVEL_DBFS).contains(&self.level_dbfs)
        {
            return Err("Invalid test signal level".into());
        }
        Ok(())
    }
}

/// Validates the fixed 8-byte `(size, version)` ABI header before copying a
/// `TestSignalConfig` across a C FFI boundary.
pub(crate) unsafe fn read_test_signal_checked(
    config: *const TestSignalConfig,
) -> Result<TestSignalConfig, String> {
    if config.is_null() {
        return Err("Null test signal config".into());
    }
    let header = unsafe { std::ptr::read_unaligned(config.cast::<ConfigHeader>()) };
    if header.size as usize != std::mem::size_of::<TestSignalConfig>()
        || header.version != TEST_SIGNAL_ABI_VERSION
    {
        return Err("Unsupported test signal config ABI".into());
    }
    Ok(unsafe { std::ptr::read_unaligned(config) })
}

const EQ_PREAMP_RAMP_FRAMES: u32 = XFADE_FRAMES;
const EQ_PARAM_RAMP_FRAMES: u32 = XFADE_FRAMES;
const EQ_INPLACE_MAX_FREQ_RATIO: f64 = 1.5;
const EQ_INPLACE_MAX_Q_RATIO: f64 = 2.0;
const EQ_INPLACE_MAX_GAIN_DELTA_DB: f64 = 18.0;
const EQ_TILE_FRAMES: usize = 64;

#[derive(Clone, Copy, Default)]
struct StageParams {
    filter_type: u32,
    ramp_left: u32,
    cur_freq_hz: f64,
    cur_gain_db: f64,
    cur_q: f64,
    target_freq_hz: f64,
    target_gain_db: f64,
    target_q: f64,
    freq_mul: f64,
    gain_step: f64,
    q_mul: f64,
}

impl StageParams {
    fn compute_coeffs(&self, sample_rate: f64) -> (f64, f64, f64, f64, f64) {
        let omega = std::f64::consts::TAU * self.cur_freq_hz / sample_rate;
        let sin_w = omega.sin();
        let cos_w = omega.cos();
        let alpha = sin_w / (2.0 * self.cur_q);
        let a_lin = 10.0_f64.powf(self.cur_gain_db / 40.0);
        let two_sqrt_a_alpha = 2.0 * a_lin.sqrt() * alpha;

        let (b0, b1, b2, a0, a1, a2) = match self.filter_type {
            EQ_FILTER_PK => (
                1.0 + alpha * a_lin,
                -2.0 * cos_w,
                1.0 - alpha * a_lin,
                1.0 + alpha / a_lin,
                -2.0 * cos_w,
                1.0 - alpha / a_lin,
            ),
            EQ_FILTER_LS => (
                a_lin * ((a_lin + 1.0) - (a_lin - 1.0) * cos_w + two_sqrt_a_alpha),
                2.0 * a_lin * ((a_lin - 1.0) - (a_lin + 1.0) * cos_w),
                a_lin * ((a_lin + 1.0) - (a_lin - 1.0) * cos_w - two_sqrt_a_alpha),
                (a_lin + 1.0) + (a_lin - 1.0) * cos_w + two_sqrt_a_alpha,
                -2.0 * ((a_lin - 1.0) + (a_lin + 1.0) * cos_w),
                (a_lin + 1.0) + (a_lin - 1.0) * cos_w - two_sqrt_a_alpha,
            ),
            EQ_FILTER_HS => (
                a_lin * ((a_lin + 1.0) + (a_lin - 1.0) * cos_w + two_sqrt_a_alpha),
                -2.0 * a_lin * ((a_lin - 1.0) + (a_lin + 1.0) * cos_w),
                a_lin * ((a_lin + 1.0) + (a_lin - 1.0) * cos_w - two_sqrt_a_alpha),
                (a_lin + 1.0) - (a_lin - 1.0) * cos_w + two_sqrt_a_alpha,
                2.0 * ((a_lin - 1.0) - (a_lin + 1.0) * cos_w),
                (a_lin + 1.0) - (a_lin - 1.0) * cos_w - two_sqrt_a_alpha,
            ),
            EQ_FILTER_LP => (
                (1.0 - cos_w) * 0.5,
                1.0 - cos_w,
                (1.0 - cos_w) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w,
                1.0 - alpha,
            ),
            EQ_FILTER_HP => (
                (1.0 + cos_w) * 0.5,
                -(1.0 + cos_w),
                (1.0 + cos_w) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w,
                1.0 - alpha,
            ),
            EQ_FILTER_NO => (
                1.0,
                -2.0 * cos_w,
                1.0,
                1.0 + alpha,
                -2.0 * cos_w,
                1.0 - alpha,
            ),
            EQ_FILTER_AP => (
                1.0 - alpha,
                -2.0 * cos_w,
                1.0 + alpha,
                1.0 + alpha,
                -2.0 * cos_w,
                1.0 - alpha,
            ),
            _ => (1.0, 0.0, 0.0, 1.0, 0.0, 0.0),
        };
        let inv_a0 = 1.0 / a0;
        (
            b0 * inv_a0,
            b1 * inv_a0,
            b2 * inv_a0,
            a1 * inv_a0,
            a2 * inv_a0,
        )
    }

    fn from_band(band: &EqBand) -> Self {
        Self {
            filter_type: band.filter_type,
            ramp_left: 0,
            cur_freq_hz: band.frequency_hz,
            cur_gain_db: band.gain_db,
            cur_q: band.q,
            target_freq_hz: band.frequency_hz,
            target_gain_db: band.gain_db,
            target_q: band.q,
            freq_mul: 1.0,
            gain_step: 0.0,
            q_mul: 1.0,
        }
    }

    fn matches_target(&self, band: &EqBand) -> bool {
        self.filter_type == band.filter_type
            && self.target_freq_hz.to_bits() == band.frequency_hz.to_bits()
            && self.target_gain_db.to_bits() == band.gain_db.to_bits()
            && self.target_q.to_bits() == band.q.to_bits()
    }

    fn can_retune_in_place(&self, band: &EqBand) -> bool {
        if self.filter_type != band.filter_type {
            return false;
        }
        if self.matches_target(band) {
            return true;
        }
        let freq_min = self.cur_freq_hz.min(band.frequency_hz);
        let freq_max = self.cur_freq_hz.max(band.frequency_hz);
        if freq_min <= 0.0 || freq_max > freq_min * EQ_INPLACE_MAX_FREQ_RATIO {
            return false;
        }
        let q_min = self.cur_q.min(band.q);
        let q_max = self.cur_q.max(band.q);
        if q_min <= 0.0 || q_max > q_min * EQ_INPLACE_MAX_Q_RATIO {
            return false;
        }
        if (band.gain_db - self.cur_gain_db).abs() > EQ_INPLACE_MAX_GAIN_DELTA_DB {
            return false;
        }
        true
    }

    /// Configures an in-place parameter ramp. Returns `true` when coefficients must be
    /// recomputed immediately (snapped without ramping).
    fn retune_to(&mut self, band: &EqBand, ramp_frames: u32) -> bool {
        if self.matches_target(band) {
            return false;
        }
        self.target_freq_hz = band.frequency_hz;
        self.target_gain_db = band.gain_db;
        self.target_q = band.q;
        if ramp_frames == 0
            || (self.cur_freq_hz.to_bits() == band.frequency_hz.to_bits()
                && self.cur_gain_db.to_bits() == band.gain_db.to_bits()
                && self.cur_q.to_bits() == band.q.to_bits())
        {
            self.cur_freq_hz = band.frequency_hz;
            self.cur_gain_db = band.gain_db;
            self.cur_q = band.q;
            self.ramp_left = 0;
            self.freq_mul = 1.0;
            self.gain_step = 0.0;
            self.q_mul = 1.0;
            return true;
        }
        let inv_n = 1.0 / ramp_frames as f64;
        self.freq_mul = (band.frequency_hz / self.cur_freq_hz).powf(inv_n);
        self.gain_step = (band.gain_db - self.cur_gain_db) * inv_n;
        self.q_mul = (band.q / self.cur_q).powf(inv_n);
        self.ramp_left = ramp_frames;
        false
    }

    #[inline]
    fn advance_ramp(&mut self) {
        self.ramp_left -= 1;
        if self.ramp_left == 0 {
            self.cur_freq_hz = self.target_freq_hz;
            self.cur_gain_db = self.target_gain_db;
            self.cur_q = self.target_q;
            self.freq_mul = 1.0;
            self.gain_step = 0.0;
            self.q_mul = 1.0;
        } else {
            self.cur_freq_hz *= self.freq_mul;
            self.cur_gain_db += self.gain_step;
            self.cur_q *= self.q_mul;
        }
    }

    fn target_pole_tail_frames(&self, sample_rate: f64) -> u32 {
        eq_band_pole_tail_frames(
            self.target_freq_hz,
            self.target_gain_db,
            self.target_q,
            sample_rate.round() as u32,
        )
    }
}

#[derive(Clone, Copy, Default)]
struct BiquadStage {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
    params: StageParams,
}

impl BiquadStage {
    #[cfg(test)]
    fn from_band(band: &EqBand, sample_rate: f64) -> Self {
        let params = StageParams::from_band(band);
        let (b0, b1, b2, a1, a2) = params.compute_coeffs(sample_rate);
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: 0.0,
            z2: 0.0,
            params,
        }
    }

    #[inline]
    fn process(&mut self, x: f64, sample_rate: f64) -> f64 {
        if self.params.ramp_left > 0 {
            self.params.advance_ramp();
            let (b0, b1, b2, a1, a2) = self.params.compute_coeffs(sample_rate);
            self.b0 = b0;
            self.b1 = b1;
            self.b2 = b2;
            self.a1 = a1;
            self.a2 = a2;
        }
        let y = self.b0 * x + self.z1;
        let next_z1 = self.b1 * x - self.a1 * y + self.z2;
        let next_z2 = self.b2 * x - self.a2 * y;
        self.z1 = if next_z1.abs() < 1e-30 { 0.0 } else { next_z1 };
        self.z2 = if next_z2.abs() < 1e-30 { 0.0 } else { next_z2 };
        y
    }
}

struct EqBank {
    active: bool,
    has_history: bool,
    channels: usize,
    dense_stages: usize,
    sparse_channel_count: usize,
    preamp_linear: f64,
    stage_counts: [usize; 32],
    sparse_channels: [usize; 32],
    b0: Box<[f64]>,
    b1: Box<[f64]>,
    b2: Box<[f64]>,
    a1: Box<[f64]>,
    a2: Box<[f64]>,
    z1: Box<[f64]>,
    z2: Box<[f64]>,
    stage_params: Box<[StageParams]>,
}

impl EqBank {
    fn new_empty(channels: usize) -> Self {
        let channels = channels.clamp(1, 32);
        let cap = MAX_EQ_STAGES_PER_CHANNEL * channels;
        Self {
            active: false,
            has_history: false,
            channels,
            dense_stages: 0,
            sparse_channel_count: 0,
            preamp_linear: 1.0,
            stage_counts: [0; 32],
            sparse_channels: [0; 32],
            b0: vec![1.0; cap].into_boxed_slice(),
            b1: vec![0.0; cap].into_boxed_slice(),
            b2: vec![0.0; cap].into_boxed_slice(),
            a1: vec![0.0; cap].into_boxed_slice(),
            a2: vec![0.0; cap].into_boxed_slice(),
            z1: vec![0.0; cap].into_boxed_slice(),
            z2: vec![0.0; cap].into_boxed_slice(),
            stage_params: vec![StageParams::default(); cap].into_boxed_slice(),
        }
    }

    fn configure_channel(&mut self, ch: usize, target: &ChannelEqTarget, sample_rate: f64) {
        let param_base = ch * MAX_EQ_STAGES_PER_CHANNEL;
        let stride = self.channels;
        for (s, band) in target.bands[..target.count].iter().enumerate() {
            let params = StageParams::from_band(band);
            let (b0, b1, b2, a1, a2) = params.compute_coeffs(sample_rate);
            let pos = s * stride + ch;
            self.b0[pos] = b0;
            self.b1[pos] = b1;
            self.b2[pos] = b2;
            self.a1[pos] = a1;
            self.a2[pos] = a2;
            self.z1[pos] = 0.0;
            self.z2[pos] = 0.0;
            self.stage_params[param_base + s] = params;
        }
        self.stage_counts[ch] = target.count;
    }

    fn refresh_layout(&mut self) {
        let channels = self.channels;
        let mut max_stages = 0usize;
        for &count in &self.stage_counts[..channels] {
            max_stages = max_stages.max(count);
        }
        // Only run the vectorized dense stage loop for leading stages where at
        // least half of channels are active (and channels >= 2); trailing sparse
        // stages run on a per-channel scalar path so channels without EQ do zero
        // biquad work.
        let mut dense_stages = 0usize;
        if channels >= 2 {
            for s in 0..max_stages {
                let active_at_stage = self.stage_counts[..channels]
                    .iter()
                    .filter(|&&c| c > s)
                    .count();
                if active_at_stage * 2 >= channels {
                    dense_stages = s + 1;
                } else {
                    break;
                }
            }
        }
        // Pad unused trailing stages within the dense prefix with identity coefficients
        // without touching any channel's active warm stages `0..stage_counts[ch]`.
        for ch in 0..channels {
            for s in self.stage_counts[ch]..dense_stages {
                let pos = s * channels + ch;
                self.b0[pos] = 1.0;
                self.b1[pos] = 0.0;
                self.b2[pos] = 0.0;
                self.a1[pos] = 0.0;
                self.a2[pos] = 0.0;
                self.z1[pos] = 0.0;
                self.z2[pos] = 0.0;
            }
        }
        let mut sparse_count = 0usize;
        for (ch, &count) in self.stage_counts[..channels].iter().enumerate() {
            if count > dense_stages {
                self.sparse_channels[sparse_count] = ch;
                sparse_count += 1;
            }
        }
        self.dense_stages = dense_stages;
        self.sparse_channel_count = sparse_count;
    }

    fn copy_channel_to_outgoing(&self, ch: usize, count: usize, dst: &mut [BiquadStage]) {
        let stride = self.channels;
        let param_base = ch * MAX_EQ_STAGES_PER_CHANNEL;
        for (s, stage) in dst.iter_mut().enumerate().take(count) {
            let pos = s * stride + ch;
            *stage = BiquadStage {
                b0: self.b0[pos],
                b1: self.b1[pos],
                b2: self.b2[pos],
                a1: self.a1[pos],
                a2: self.a2[pos],
                z1: self.z1[pos],
                z2: self.z2[pos],
                params: self.stage_params[param_base + s],
            };
        }
    }

    #[inline]
    fn stage_has_nonzero_state(&self, ch: usize, s: usize) -> bool {
        let pos = s * self.channels + ch;
        self.z1[pos] != 0.0 || self.z2[pos] != 0.0
    }

    #[inline]
    fn stage_target_pole_tail_frames(&self, ch: usize, s: usize, sample_rate: f64) -> u32 {
        self.stage_params[ch * MAX_EQ_STAGES_PER_CHANNEL + s].target_pole_tail_frames(sample_rate)
    }

    #[inline]
    fn process_channel_sample(
        &mut self,
        ch: usize,
        bank: &mut ChannelBankMeta,
        x: f64,
        sample_rate: f64,
    ) -> f64 {
        if !bank.active {
            return x;
        }
        bank.has_history = true;
        self.has_history = true;
        let mut y = bank.apply_preamp_sample(x);
        let count = bank.stage_count;
        let stride = self.channels;
        let has_stage_ramp = bank.stage_ramp_left > 0;
        let param_base = ch * MAX_EQ_STAGES_PER_CHANNEL;
        for s in 0..count {
            let pos = s * stride + ch;
            if has_stage_ramp {
                let p = &mut self.stage_params[param_base + s];
                if p.ramp_left > 0 {
                    p.advance_ramp();
                    let (b0, b1, b2, a1, a2) = p.compute_coeffs(sample_rate);
                    self.b0[pos] = b0;
                    self.b1[pos] = b1;
                    self.b2[pos] = b2;
                    self.a1[pos] = a1;
                    self.a2[pos] = a2;
                }
            }
            let b0 = self.b0[pos];
            let b1 = self.b1[pos];
            let b2 = self.b2[pos];
            let a1 = self.a1[pos];
            let a2 = self.a2[pos];
            let z1 = self.z1[pos];
            let z2 = self.z2[pos];
            let out = b0 * y + z1;
            let next_z1 = b1 * y - a1 * out + z2;
            let next_z2 = b2 * y - a2 * out;
            self.z1[pos] = if next_z1.abs() < 1e-30 { 0.0 } else { next_z1 };
            self.z2[pos] = if next_z2.abs() < 1e-30 { 0.0 } else { next_z2 };
            y = out;
        }
        y
    }

    #[cfg(test)]
    fn configure_from(&mut self, config: &Config) {
        self.active = config.eq_active();
        self.has_history = false;
        if !self.active {
            self.dense_stages = 0;
            self.sparse_channel_count = 0;
            self.preamp_linear = 1.0;
            self.stage_counts = [0; 32];
            return;
        }
        self.preamp_linear = if config.eq_preamp_db == 0.0 {
            1.0
        } else {
            10.0_f64.powf(config.eq_preamp_db / 20.0)
        };
        let sr = config.sample_rate as f64;
        let channels = (config.channels as usize).min(self.channels);
        for ch in 0..channels {
            let target = ChannelEqTarget::from_config(config, ch);
            self.configure_channel(ch, &target, sr);
        }
        self.refresh_layout();
    }

    #[cfg(test)]
    #[inline]
    fn process_sample(&mut self, ch: usize, x: f64) -> f64 {
        if !self.active {
            return x;
        }
        self.has_history = true;
        let mut y = x * self.preamp_linear;
        let count = self.stage_counts[ch];
        let stride = self.channels;
        for s in 0..count {
            let pos = s * stride + ch;
            let b0 = self.b0[pos];
            let b1 = self.b1[pos];
            let b2 = self.b2[pos];
            let a1 = self.a1[pos];
            let a2 = self.a2[pos];
            let z1 = self.z1[pos];
            let z2 = self.z2[pos];
            let out = b0 * y + z1;
            let next_z1 = b1 * y - a1 * out + z2;
            let next_z2 = b2 * y - a2 * out;
            self.z1[pos] = if next_z1.abs() < 1e-30 { 0.0 } else { next_z1 };
            self.z2[pos] = if next_z2.abs() < 1e-30 { 0.0 } else { next_z2 };
            y = out;
        }
        y
    }

    #[inline]
    fn process_block(&mut self, buf: &mut [f64], frames: usize) {
        if !self.active || frames == 0 {
            return;
        }
        self.has_history = true;
        let channels = self.channels;
        let total = frames * channels;
        debug_assert!(buf.len() >= total);
        let buf = &mut buf[..total];
        if self.preamp_linear != 1.0 {
            let preamp = self.preamp_linear;
            for s in buf.iter_mut() {
                *s *= preamp;
            }
        }
        for s in 0..self.dense_stages {
            let base = s * channels;
            let b0 = &self.b0[base..base + channels];
            let b1 = &self.b1[base..base + channels];
            let b2 = &self.b2[base..base + channels];
            let a1 = &self.a1[base..base + channels];
            let a2 = &self.a2[base..base + channels];
            let z1 = &mut self.z1[base..base + channels];
            let z2 = &mut self.z2[base..base + channels];

            for frame in buf.chunks_exact_mut(channels) {
                for ch in 0..channels {
                    let x = frame[ch];
                    let y = b0[ch] * x + z1[ch];
                    let next_z1 = b1[ch] * x - a1[ch] * y + z2[ch];
                    let next_z2 = b2[ch] * x - a2[ch] * y;
                    z1[ch] = if next_z1.abs() < 1e-30 { 0.0 } else { next_z1 };
                    z2[ch] = if next_z2.abs() < 1e-30 { 0.0 } else { next_z2 };
                    frame[ch] = y;
                }
            }
        }
        let sparse_channels = self.sparse_channels;
        for &ch in &sparse_channels[..self.sparse_channel_count] {
            let count = self.stage_counts[ch];
            for s in self.dense_stages..count {
                let pos = s * channels + ch;
                let b0 = self.b0[pos];
                let b1 = self.b1[pos];
                let b2 = self.b2[pos];
                let a1 = self.a1[pos];
                let a2 = self.a2[pos];
                let mut z1 = self.z1[pos];
                let mut z2 = self.z2[pos];
                for frame in buf.chunks_exact_mut(channels) {
                    let x = frame[ch];
                    let y = b0 * x + z1;
                    let next_z1 = b1 * x - a1 * y + z2;
                    let next_z2 = b2 * x - a2 * y;
                    z1 = if next_z1.abs() < 1e-30 { 0.0 } else { next_z1 };
                    z2 = if next_z2.abs() < 1e-30 { 0.0 } else { next_z2 };
                    frame[ch] = y;
                }
                self.z1[pos] = z1;
                self.z2[pos] = z2;
            }
        }
    }
}

#[derive(Clone, Copy)]
struct ChannelBankMeta {
    active: bool,
    has_history: bool,
    eq_enabled: bool,
    stage_count: usize,
    tail_frames: u32,
    target_tail_frames: u32,
    state_decay_frames: u32,
    stage_ramp_left: u32,
    preamp_linear: f64,
    preamp_target: f64,
    preamp_step: f64,
    preamp_ramp_left: u32,
}

impl Default for ChannelBankMeta {
    fn default() -> Self {
        Self {
            active: false,
            has_history: false,
            eq_enabled: false,
            stage_count: 0,
            tail_frames: 0,
            target_tail_frames: 0,
            state_decay_frames: 0,
            stage_ramp_left: 0,
            preamp_linear: 1.0,
            preamp_target: 1.0,
            preamp_step: 0.0,
            preamp_ramp_left: 0,
        }
    }
}

impl ChannelBankMeta {
    #[inline]
    fn refresh_active(&mut self) {
        self.active = self.eq_enabled
            && (self.stage_count > 0 || self.preamp_ramp_left > 0 || self.preamp_linear != 1.0);
    }

    #[inline]
    fn effective_tail_frames(&self) -> u32 {
        if self.has_history {
            self.tail_frames
        } else {
            0
        }
    }

    #[inline(always)]
    fn apply_preamp_sample(&mut self, x: f64) -> f64 {
        if self.preamp_ramp_left > 0 {
            self.preamp_ramp_left -= 1;
            if self.preamp_ramp_left == 0 {
                self.preamp_linear = self.preamp_target;
                self.preamp_step = 0.0;
            } else {
                self.preamp_linear += self.preamp_step;
            }
        }
        x * self.preamp_linear
    }
}

#[derive(Clone, Copy, Default)]
struct ChannelEqState {
    active: ChannelBankMeta,
    outgoing: ChannelBankMeta,
    xfade_left: u32,
    has_pending: bool,
}

struct ChannelEqTarget {
    eq_enabled: bool,
    preamp_linear: f64,
    bands: [EqBand; MAX_EQ_STAGES_PER_CHANNEL],
    count: usize,
    tail_frames: u32,
}

impl ChannelEqTarget {
    fn from_config(config: &Config, ch: usize) -> Self {
        let eq_enabled = config.eq_enabled != 0;
        let mut bands = [EqBand::default(); MAX_EQ_STAGES_PER_CHANNEL];
        if !eq_enabled {
            return Self {
                eq_enabled: false,
                preamp_linear: 1.0,
                bands,
                count: 0,
                tail_frames: 0,
            };
        }
        let preamp_linear = if config.eq_preamp_db == 0.0 {
            1.0
        } else {
            10.0_f64.powf(config.eq_preamp_db / 20.0)
        };
        let mut count = 0usize;
        let mut tail_frames = 0u32;
        let gcount = (config.eq_global_count as usize).min(MAX_EQ_BANDS);
        for band in &config.eq_global_bands[..gcount] {
            if band.enabled != 0 && count < MAX_EQ_STAGES_PER_CHANNEL {
                bands[count] = *band;
                tail_frames = tail_frames
                    .saturating_add(band.tail_frames(config.sample_rate))
                    .min(MAX_EQ_TAIL_FRAMES);
                count += 1;
            }
        }
        let ccount = (config.eq_channel_counts[ch] as usize).min(MAX_EQ_BANDS);
        for band in &config.eq_channel_bands[ch][..ccount] {
            if band.enabled != 0 && count < MAX_EQ_STAGES_PER_CHANNEL {
                bands[count] = *band;
                tail_frames = tail_frames
                    .saturating_add(band.tail_frames(config.sample_rate))
                    .min(MAX_EQ_TAIL_FRAMES);
                count += 1;
            }
        }
        Self {
            eq_enabled,
            preamp_linear,
            bands,
            count,
            tail_frames,
        }
    }
}

#[inline]
fn outgoing_stage_range(ch: usize) -> std::ops::Range<usize> {
    let base = ch * MAX_EQ_STAGES_PER_CHANNEL;
    base..base + MAX_EQ_STAGES_PER_CHANNEL
}

#[inline]
fn process_outgoing_channel(
    bank: &mut ChannelBankMeta,
    stages: &mut [BiquadStage],
    x: f64,
    sample_rate: f64,
) -> f64 {
    if !bank.active {
        return x;
    }
    bank.has_history = true;
    let mut y = bank.apply_preamp_sample(x);
    let count = bank.stage_count;
    for stage in &mut stages[..count] {
        y = stage.process(y, sample_rate);
    }
    y
}

struct EqState {
    sample_rate: f64,
    num_channels: usize,
    active_bank: EqBank,
    outgoing_stages: Box<[BiquadStage]>,
    channel_states: [ChannelEqState; 32],
    pending_config: Config,
}

impl EqState {
    fn new(config: &Config) -> Box<Self> {
        let num_channels = (config.channels as usize).clamp(1, 32);
        let mut state = Box::new(Self {
            sample_rate: config.sample_rate as f64,
            num_channels,
            active_bank: EqBank::new_empty(num_channels),
            outgoing_stages: vec![BiquadStage::default(); num_channels * MAX_EQ_STAGES_PER_CHANNEL]
                .into_boxed_slice(),
            channel_states: [ChannelEqState::default(); 32],
            pending_config: *config,
        });
        for ch in 0..num_channels {
            let target = ChannelEqTarget::from_config(config, ch);
            state.configure_active_channel(ch, &target);
        }
        state.active_bank.refresh_layout();
        state.sync_active_bank_steady_fields();
        state
    }

    fn configure_active_channel(&mut self, ch: usize, target: &ChannelEqTarget) {
        self.active_bank
            .configure_channel(ch, target, self.sample_rate);
        let meta = &mut self.channel_states[ch].active;
        meta.has_history = false;
        meta.eq_enabled = target.eq_enabled;
        meta.stage_count = target.count;
        meta.tail_frames = target.tail_frames;
        meta.target_tail_frames = target.tail_frames;
        meta.state_decay_frames = 0;
        meta.stage_ramp_left = 0;
        meta.preamp_linear = target.preamp_linear;
        meta.preamp_target = target.preamp_linear;
        meta.preamp_step = 0.0;
        meta.preamp_ramp_left = 0;
        meta.refresh_active();
    }

    #[inline]
    fn sync_active_bank_steady_fields(&mut self) {
        self.active_bank.preamp_linear = self.channel_states[0].active.preamp_linear;
        self.active_bank.active = self.channel_states[..self.num_channels]
            .iter()
            .any(|c| c.active.active);
    }

    fn channel_matches_target(&self, ch: usize, target: &ChannelEqTarget) -> bool {
        let meta = &self.channel_states[ch].active;
        if meta.eq_enabled != target.eq_enabled
            || meta.preamp_target.to_bits() != target.preamp_linear.to_bits()
            || meta.stage_count != target.count
        {
            return false;
        }
        let param_base = ch * MAX_EQ_STAGES_PER_CHANNEL;
        let params = &self.active_bank.stage_params[param_base..param_base + target.count];
        for (stage, band) in params.iter().zip(&target.bands[..target.count]) {
            if !stage.matches_target(band) {
                return false;
            }
        }
        true
    }

    fn can_retune_channel_in_place(&self, ch: usize, target: &ChannelEqTarget) -> bool {
        let meta = &self.channel_states[ch].active;
        if meta.eq_enabled != target.eq_enabled || meta.stage_count != target.count {
            return false;
        }
        let param_base = ch * MAX_EQ_STAGES_PER_CHANNEL;
        let params = &self.active_bank.stage_params[param_base..param_base + target.count];
        for (stage, band) in params.iter().zip(&target.bands[..target.count]) {
            if !stage.can_retune_in_place(band) {
                return false;
            }
        }
        true
    }

    /// Applies `target` to channel `ch`. Returns `true` when stage topology changed and
    /// `active_bank.refresh_layout()` must be called.
    fn apply_channel_target(
        &mut self,
        ch: usize,
        target: &ChannelEqTarget,
        crossfade: bool,
    ) -> bool {
        if !crossfade {
            self.configure_active_channel(ch, target);
            self.channel_states[ch].xfade_left = 0;
            self.channel_states[ch].has_pending = false;
            return true;
        }

        if self.channel_matches_target(ch, target) {
            self.channel_states[ch].has_pending = false;
            return false;
        }

        if self.channel_states[ch].xfade_left > 0 {
            // Coalesce updates arriving during an in-flight per-channel crossfade instead of
            // overwriting the outgoing bank while it still contributes to output.
            self.channel_states[ch].has_pending = true;
            return false;
        }

        if self.can_retune_channel_in_place(ch, target) {
            let sr = self.sample_rate;
            let param_base = ch * MAX_EQ_STAGES_PER_CHANNEL;
            let stride = self.active_bank.channels;
            let mut max_stage_ramp = 0u32;
            let mut post_ramp_pole_tail = 0u32;
            for (s, band) in target.bands[..target.count].iter().enumerate() {
                let p = &mut self.active_bank.stage_params[param_base + s];
                if p.retune_to(band, EQ_PARAM_RAMP_FRAMES) {
                    let (b0, b1, b2, a1, a2) = p.compute_coeffs(sr);
                    let pos = s * stride + ch;
                    self.active_bank.b0[pos] = b0;
                    self.active_bank.b1[pos] = b1;
                    self.active_bank.b2[pos] = b2;
                    self.active_bank.a1[pos] = a1;
                    self.active_bank.a2[pos] = a2;
                }
                let ramp_left = p.ramp_left;
                let pole_tail = p.target_pole_tail_frames(sr);
                max_stage_ramp = max_stage_ramp.max(ramp_left);
                if ramp_left > 0 || self.active_bank.stage_has_nonzero_state(ch, s) {
                    post_ramp_pole_tail = post_ramp_pole_tail
                        .saturating_add(pole_tail)
                        .min(MAX_EQ_TAIL_FRAMES);
                }
            }
            let meta = &mut self.channel_states[ch].active;
            meta.stage_ramp_left = max_stage_ramp;
            meta.target_tail_frames = target.tail_frames;
            if max_stage_ramp > 0 {
                let ramp_and_decay = max_stage_ramp
                    .saturating_add(post_ramp_pole_tail)
                    .min(MAX_EQ_TAIL_FRAMES);
                meta.tail_frames = meta
                    .tail_frames
                    .max(target.tail_frames)
                    .max(ramp_and_decay)
                    .min(MAX_EQ_TAIL_FRAMES);
            } else {
                if post_ramp_pole_tail > target.tail_frames {
                    meta.state_decay_frames = meta.state_decay_frames.max(post_ramp_pole_tail);
                }
                meta.tail_frames = target
                    .tail_frames
                    .max(meta.state_decay_frames)
                    .min(MAX_EQ_TAIL_FRAMES);
            }
            if meta.preamp_target.to_bits() != target.preamp_linear.to_bits() {
                meta.preamp_target = target.preamp_linear;
                if meta.preamp_linear.to_bits() == target.preamp_linear.to_bits() {
                    meta.preamp_ramp_left = 0;
                    meta.preamp_step = 0.0;
                } else {
                    meta.preamp_ramp_left = EQ_PREAMP_RAMP_FRAMES;
                    meta.preamp_step =
                        (target.preamp_linear - meta.preamp_linear) / EQ_PREAMP_RAMP_FRAMES as f64;
                }
            }
            meta.refresh_active();
            self.channel_states[ch].has_pending = false;
            return false;
        }

        let old_count = self.channel_states[ch].active.stage_count;
        self.active_bank.copy_channel_to_outgoing(
            ch,
            old_count,
            &mut self.outgoing_stages[outgoing_stage_range(ch)],
        );
        self.channel_states[ch].outgoing = self.channel_states[ch].active;
        self.configure_active_channel(ch, target);
        self.channel_states[ch].xfade_left = XFADE_FRAMES;
        self.channel_states[ch].has_pending = false;
        true
    }

    fn update(&mut self, config: &Config, crossfade: bool) {
        self.pending_config = *config;
        let mut layout_dirty = false;
        for ch in 0..self.num_channels {
            let target = ChannelEqTarget::from_config(config, ch);
            if self.apply_channel_target(ch, &target, crossfade) {
                layout_dirty = true;
            }
        }
        if layout_dirty {
            self.active_bank.refresh_layout();
        }
        self.sync_active_bank_steady_fields();
    }

    #[inline]
    fn needs_processing(&self) -> bool {
        for ch_state in &self.channel_states[..self.num_channels] {
            if ch_state.xfade_left > 0 || ch_state.has_pending || ch_state.active.active {
                return true;
            }
        }
        false
    }

    #[inline]
    fn is_settled(&self) -> bool {
        for ch_state in &self.channel_states[..self.num_channels] {
            let active = &ch_state.active;
            if ch_state.xfade_left > 0
                || ch_state.has_pending
                || active.preamp_ramp_left > 0
                || active.stage_ramp_left > 0
            {
                return false;
            }
        }
        true
    }

    #[inline]
    fn is_steady_active(&self) -> bool {
        let mut any_active = false;
        let preamp0 = self.channel_states[0].active.preamp_linear.to_bits();
        for ch_state in &self.channel_states[..self.num_channels] {
            let active = &ch_state.active;
            if ch_state.xfade_left > 0
                || ch_state.has_pending
                || active.stage_ramp_left > 0
                || active.preamp_ramp_left > 0
                || active.preamp_linear.to_bits() != preamp0
            {
                return false;
            }
            any_active |= active.active;
        }
        any_active
    }

    #[inline]
    fn process_steady_block(&mut self, buf: &mut [f64], frames: usize) {
        if frames == 0 {
            return;
        }
        self.active_bank.preamp_linear = self.channel_states[0].active.preamp_linear;
        self.active_bank.active = true;
        self.active_bank.process_block(buf, frames);
        let frames_u32 = frames as u32;
        for ch_state in &mut self.channel_states[..self.num_channels] {
            let active_meta = &mut ch_state.active;
            if active_meta.active {
                active_meta.has_history = true;
            }
            if active_meta.state_decay_frames > 0 {
                active_meta.state_decay_frames =
                    active_meta.state_decay_frames.saturating_sub(frames_u32);
                active_meta.tail_frames = active_meta
                    .target_tail_frames
                    .max(active_meta.state_decay_frames)
                    .min(MAX_EQ_TAIL_FRAMES);
            }
        }
    }

    fn active_tail_frames(&self) -> u32 {
        let mut max_tail = 0u32;
        for (ch, ch_state) in self.channel_states[..self.num_channels].iter().enumerate() {
            let active_tail = ch_state.active.effective_tail_frames();
            let ch_tail = if ch_state.xfade_left == 0 {
                active_tail
            } else {
                // Outgoing bank contributes with non-zero weight while xfade_left > 1
                // (on the final crossfade frame xfade_left == 1, xfade_t == 1.0).
                let prev_contrib = ch_state
                    .outgoing
                    .effective_tail_frames()
                    .min(ch_state.xfade_left.saturating_sub(1));
                let active_contrib = if ch_state.has_pending {
                    let pending_target = ChannelEqTarget::from_config(&self.pending_config, ch);
                    if self.can_retune_channel_in_place(ch, &pending_target) {
                        // Queued update will retune active_bank in place once xfade_left reaches 0,
                        // preserving its warm z1/z2 state instead of crossfading it out.
                        let mut post_ramp_pole_tail = 0u32;
                        let sr = self.sample_rate.round() as u32;
                        for (s, band) in pending_target.bands[..pending_target.count]
                            .iter()
                            .enumerate()
                        {
                            if self.active_bank.stage_has_nonzero_state(ch, s) || active_tail > 0 {
                                post_ramp_pole_tail = post_ramp_pole_tail
                                    .saturating_add(eq_band_pole_tail_frames(
                                        band.frequency_hz,
                                        band.gain_db,
                                        band.q,
                                        sr,
                                    ))
                                    .min(MAX_EQ_TAIL_FRAMES);
                            }
                        }
                        let pending_inplace_tail = if active_tail > 0 {
                            ch_state
                                .xfade_left
                                .saturating_add(EQ_PARAM_RAMP_FRAMES)
                                .saturating_add(post_ramp_pole_tail)
                        } else {
                            0
                        };
                        active_tail.max(pending_inplace_tail)
                    } else {
                        // Active bank contributes through the remainder of the current crossfade
                        // and then as the outgoing bank during the queued XFADE_FRAMES crossfade.
                        // A newly created cold pending bank receives only zero input during drain,
                        // so it contributes no tail.
                        let pending_active_window = ch_state
                            .xfade_left
                            .saturating_add(XFADE_FRAMES.saturating_sub(1));
                        active_tail.min(pending_active_window)
                    }
                } else {
                    active_tail
                };
                active_contrib.max(prev_contrib)
            };
            max_tail = max_tail.max(ch_tail);
        }
        max_tail.min(MAX_EQ_TAIL_FRAMES)
    }

    #[inline]
    fn process_sample(&mut self, ch: usize, x: f64) -> f64 {
        let ch_state = &mut self.channel_states[ch];
        if ch_state.xfade_left > 0 {
            let xfade_t = (XFADE_FRAMES - ch_state.xfade_left + 1) as f64 / XFADE_FRAMES as f64;
            let y_prev = process_outgoing_channel(
                &mut ch_state.outgoing,
                &mut self.outgoing_stages[outgoing_stage_range(ch)],
                x,
                self.sample_rate,
            );
            let y_new = self.active_bank.process_channel_sample(
                ch,
                &mut ch_state.active,
                x,
                self.sample_rate,
            );
            y_prev * (1.0 - xfade_t) + y_new * xfade_t
        } else {
            self.active_bank
                .process_channel_sample(ch, &mut ch_state.active, x, self.sample_rate)
        }
    }

    #[inline]
    fn finish_frame(&mut self) {
        let mut layout_dirty = false;
        for ch in 0..self.num_channels {
            let active_meta = &mut self.channel_states[ch].active;
            if active_meta.stage_ramp_left > 0 {
                active_meta.stage_ramp_left -= 1;
                if active_meta.stage_ramp_left == 0 {
                    let mut decay_tail = 0u32;
                    for s in 0..active_meta.stage_count {
                        if self.active_bank.stage_has_nonzero_state(ch, s) {
                            decay_tail = decay_tail
                                .saturating_add(self.active_bank.stage_target_pole_tail_frames(
                                    ch,
                                    s,
                                    self.sample_rate,
                                ))
                                .min(MAX_EQ_TAIL_FRAMES);
                        }
                    }
                    active_meta.state_decay_frames = if decay_tail > active_meta.target_tail_frames
                    {
                        decay_tail
                    } else {
                        0
                    };
                    active_meta.tail_frames = active_meta
                        .target_tail_frames
                        .max(active_meta.state_decay_frames)
                        .min(MAX_EQ_TAIL_FRAMES);
                }
            } else if active_meta.state_decay_frames > 0 {
                active_meta.state_decay_frames -= 1;
                active_meta.tail_frames = active_meta
                    .target_tail_frames
                    .max(active_meta.state_decay_frames)
                    .min(MAX_EQ_TAIL_FRAMES);
            }
            active_meta.refresh_active();

            if self.channel_states[ch].xfade_left > 0 {
                let prev_meta = &mut self.channel_states[ch].outgoing;
                if prev_meta.stage_ramp_left > 0 {
                    prev_meta.stage_ramp_left -= 1;
                }
                self.channel_states[ch].xfade_left -= 1;
                if self.channel_states[ch].xfade_left == 0 && self.channel_states[ch].has_pending {
                    self.channel_states[ch].has_pending = false;
                    let target = ChannelEqTarget::from_config(&self.pending_config, ch);
                    if self.apply_channel_target(ch, &target, true) {
                        layout_dirty = true;
                    }
                }
            }
        }
        if layout_dirty {
            self.active_bank.refresh_layout();
        }
        self.sync_active_bank_steady_fields();
    }
}
pub(crate) const TRUE_PEAK_GROUP_DELAY: u32 = 6;
const TRUE_PEAK_TAPS_PER_PHASE: usize = 12;
const TRUE_PEAK_RING_SLOTS: usize = 2 * TRUE_PEAK_TAPS_PER_PHASE;

const BINAURAL_TAPS: usize = 38;
// Preserve at least 10 frames of gain smoothing. Short user-selected delays
// retain the existing detector, including sample-peak mode below six frames.
const BINAURAL_MIN_LOOKAHEAD: u32 = BINAURAL_TAPS as u32 + 8;

/// Extra stereo sidechain for the binaural backend. The normal meter still
/// reports measured input peaks, independent of this gain safety bound.
struct BinauralPeakGuard {
    history: [[f64; BINAURAL_TAPS * 2]; 2],
    head: usize,
    sinc: [[f64; BINAURAL_TAPS]; 5],
    sinc_l1: [f64; 5],
    annex: [[f64; 12]; 4],
    annex_l1: [f64; 4],
    // The old delay tap stays audible during a live lookahead change. Its
    // attack history must survive re-priming the incoming (possibly much
    // shorter) sidechain from the pending ring.
    fade_buf: Vec<f64>,
    fade_len: usize,
    fade_pos: usize,
    fade_sum: f64,
    fade_gain: f64,
}

impl BinauralPeakGuard {
    // Control thread only. The Annex 2 phases straddle the integer sample
    // grid. Also check a longer sinc on the 0, 1/4, 1/2, 3/4 grid, including
    // the mid-point peaks of a 12 kHz tone sampled at 45 degrees.
    fn new() -> Self {
        // ITU-R BS.1770-5, Annex 2, pp. 18-19. The final two phases are mirrors.
        const PHASES: [[i16; 12]; 2] = [
            [
                14, 90, -161, 272, -487, 1125, 7964, -838, 390, -218, 122, -68,
            ],
            [
                -239, 240, -424, 730, -1364, 3810, 6388, -1641, 832, -477, 271, -155,
            ],
        ];
        let annex = std::array::from_fn(|p| {
            std::array::from_fn(|i| {
                let tap = if p < 2 {
                    PHASES[p][i]
                } else {
                    PHASES[3 - p][11 - i]
                };
                f64::from(tap) / 8192.0
            })
        });
        // Cover a full 64-tap Blackman sinc within the 48-frame delay.
        // Every emitted sample is itself <= ceiling, so omitted outer taps
        // contribute at most ceiling * tail_l1 / dc. Reserve exactly that
        // budget when constraining the inner 38 taps, leaving 12 attack frames.
        let sinc = std::array::from_fn(|p| {
            if p >= 3 {
                // At the lowest device rate the anti-alias filter can remove
                // cancellations even when the 48 kHz waveform is safe.
                // Approximate its integer and half-sample phases on the
                // existing lookahead. The normalized cutoff follows the
                // prototype centre tap of HighQualitySinc times 44.1/48.
                let cutoff = 0.965_728_423_539_374_6 * (44_100. / 48_000.);
                let radius = BINAURAL_TAPS as f64 / 2.;
                let taps: [f64; BINAURAL_TAPS] = std::array::from_fn(|i| {
                    let x = std::f64::consts::PI * (i as f64 - radius + (p - 3) as f64 * 0.5);
                    let c = (x / radius).cos();
                    let low = if x == 0. {
                        cutoff
                    } else {
                        (cutoff * x).sin() / x
                    };
                    low * (0.34 + 0.5 * c + 0.16 * c * c)
                });
                let dc = taps.iter().sum::<f64>();
                return taps.map(|t| t / dc);
            }
            const START: usize = (64 - BINAURAL_TAPS) / 2;
            let mut taps = [0.; BINAURAL_TAPS];
            let mut dc = 0.;
            let mut tail_l1 = 0.;
            for i in 0..64 {
                let x = std::f64::consts::PI * (i as f64 - 32. + (p + 1) as f64 * 0.25);
                let c = (x / 32.).cos();
                let t = (x.sin() / x) * (0.34 + 0.5 * c + 0.16 * c * c);
                dc += t;
                if (START..START + BINAURAL_TAPS).contains(&i) {
                    taps[i - START] = t;
                } else {
                    tail_l1 += t.abs();
                }
            }
            taps.map(|t| t / (dc - tail_l1))
        });
        let annex_l1 = annex.map(|taps| taps.iter().map(|v| v.abs()).sum());
        let sinc_l1 = sinc.map(|taps| taps.iter().map(|v| v.abs()).sum());
        Self {
            history: [[0.; BINAURAL_TAPS * 2]; 2],
            head: 0,
            sinc,
            sinc_l1,
            annex,
            annex_l1,
            fade_buf: Vec::new(),
            fade_len: 0,
            fade_pos: 0,
            fade_sum: 0.,
            fade_gain: 1.,
        }
    }

    fn reset_history(&mut self) {
        self.history.fill([0.; BINAURAL_TAPS * 2]);
        self.head = 0;
    }

    /// Bound the *output* of one interpolation phase, even during an attack.
    /// The gain applied to each sample is the mean of m gains in [0, G].
    /// Regrouping the FIR terms by these gains gives weights b equal to the
    /// m-wide sliding sums of x*h, including partial windows at both ends.
    /// The larger of the positive and negative weight totals is
    /// (|sum(b)| + sum(|b|))/2, with sum(b) = m * dot(x,h). Hold this bound
    /// until the last sample of the interpolation window leaves the delay.
    #[inline]
    fn phase_bound<const N: usize>(x: &[f64], h: &[f64; N], m: usize, threshold: f64) -> f64 {
        let x = &x[..N];
        let mut prod = [0.; N];
        let mut s0 = 0.;
        let mut s1 = 0.;
        let mut s2 = 0.;
        let mut s3 = 0.;
        let mut i = 0;
        while i + 4 <= N {
            let p0 = x[i] * h[i];
            let p1 = x[i + 1] * h[i + 1];
            let p2 = x[i + 2] * h[i + 2];
            let p3 = x[i + 3] * h[i + 3];
            prod[i] = p0;
            prod[i + 1] = p1;
            prod[i + 2] = p2;
            prod[i + 3] = p3;
            s0 += p0.abs();
            s1 += p1.abs();
            s2 += p2.abs();
            s3 += p3.abs();
            i += 4;
        }
        let mut abs_sum = (s0 + s1) + (s2 + s3);
        while i < N {
            let p = x[i] * h[i];
            prod[i] = p;
            abs_sum += p.abs();
            i += 1;
        }
        // Each product appears in m sliding windows, so l1 <= m * abs_sum and
        // |sum| <= abs_sum, which implies phase_bound <= abs_sum unconditionally.
        if abs_sum <= threshold {
            return 0.;
        }
        let mut prefix = [0.; N];
        let mut sum = 0.;
        let mut l1 = 0.;
        if m >= N {
            for i in 0..N {
                sum += prod[i];
                prefix[i] = sum;
                l1 += sum.abs();
            }
            l1 += (m - N) as f64 * sum.abs();
            for &p in &prefix[..N - 1] {
                l1 += (sum - p).abs();
            }
        } else {
            for i in 0..m {
                sum += prod[i];
                prefix[i] = sum;
                l1 += sum.abs();
            }
            for i in m..N {
                sum += prod[i];
                prefix[i] = sum;
                l1 += (sum - prefix[i - m]).abs();
            }
            for &p in &prefix[N - m..N - 1] {
                l1 += (sum - p).abs();
            }
        }
        0.5 * (sum.abs() + l1 / m as f64)
    }

    #[inline]
    fn push(&mut self, frame: &[f32], smooth_len: usize, ceiling: f64) -> f64 {
        debug_assert_eq!(frame.len(), 2);
        let head = if self.head == 0 {
            BINAURAL_TAPS - 1
        } else {
            self.head - 1
        };
        self.head = head;
        for (buf, &s) in self.history.iter_mut().zip(frame) {
            let v = f64::from(s);
            buf[head] = v;
            buf[head + BINAURAL_TAPS] = v;
        }
        self.bound(smooth_len, ceiling)
    }

    // A device-rate conversion changes the waveform near Nyquist. Neither
    // the 48 kHz Annex 2 meter nor the finite sinc phases above see the
    // associated ringing. Reserve one local RMS of this band in the gain
    // sidechain. This is a margin for the tested SRCs, not a bound for an
    // arbitrary reconstruction filter. No gain is applied to the audio here.
    //
    // ((1 - z^-1) / 2)^20 has unit L1 norm and magnitude sin(pi*f/fs)^20:
    // exactly zero at DC, -60 dB at 12 kHz and about -3 dB at the 44.1 kHz
    // converter's transition. Six overlapping windows span the existing
    // history. Advancing by one input frame rotates the sampled phases.
    #[inline]
    fn device_margin(x: &[f64]) -> f64 {
        let mut sum = 0.;
        for w in x.windows(21).step_by(3) {
            let high = (w[0] + w[20]) - 20. * (w[1] + w[19]) + 190. * (w[2] + w[18])
                - 1140. * (w[3] + w[17])
                + 4845. * (w[4] + w[16])
                - 15504. * (w[5] + w[15])
                + 38760. * (w[6] + w[14])
                - 77520. * (w[7] + w[13])
                + 125970. * (w[8] + w[12])
                - 167960. * (w[9] + w[11])
                + 184756. * w[10];
            sum += high * high;
        }
        (sum / 6.).sqrt() / 1_048_576.
    }

    fn bound(&self, smooth_len: usize, ceiling: f64) -> f64 {
        debug_assert!(smooth_len > 0);
        const EPS_SCALE: f64 = 1.0 + 4.0 * (f32::EPSILON as f64);
        let ceiling_threshold = ceiling / EPS_SCALE;
        let mut bound = 0.0_f64;
        for buf in &self.history {
            let x = &buf[self.head..self.head + BINAURAL_TAPS];
            let mut m0 = 0.0_f64;
            let mut m1 = 0.0_f64;
            for &[a, b] in x[..12].as_chunks::<2>().0 {
                m0 = m0.max(a.abs());
                m1 = m1.max(b.abs());
            }
            let max_abs_12 = m0.max(m1);
            for &[a, b] in x[12..BINAURAL_TAPS].as_chunks::<2>().0 {
                m0 = m0.max(a.abs());
                m1 = m1.max(b.abs());
            }
            let max_abs_38 = m0.max(m1);
            if max_abs_38 == 0.0 {
                continue;
            }
            // Each phase has L1 < 3, so adding a unit-L1 margin still
            // cannot engage the limiter below a quarter of the ceiling.
            let margin = if 4. * max_abs_38 > ceiling_threshold {
                Self::device_margin(x)
            } else {
                0.
            };
            let mut ear = x[0].abs();
            let floor = bound.max(ceiling_threshold) - margin;
            let mut threshold = ear.max(floor);
            for (taps, &l1) in self.annex.iter().zip(&self.annex_l1) {
                if max_abs_12 * l1 > threshold {
                    let pb = Self::phase_bound(x, taps, smooth_len, threshold);
                    if pb > ear {
                        ear = pb;
                        threshold = ear.max(floor);
                    }
                }
            }
            for (taps, &l1) in self.sinc.iter().zip(&self.sinc_l1) {
                if max_abs_38 * l1 > threshold {
                    let pb = Self::phase_bound(x, taps, smooth_len, threshold);
                    if pb > ear {
                        ear = pb;
                        threshold = ear.max(floor);
                    }
                }
            }
            bound = bound.max(ear + margin);
        }
        // Allow for the final f64 -> f32 conversion and dot-product rounding.
        bound * EPS_SCALE
    }

    fn fade_envelope(&mut self, ceiling: f64) -> f64 {
        // Hold the outgoing queue's strongest pending reduction through the
        // fade. New arrivals can still reduce gain at the old attack rate.
        let peak = self.bound(self.fade_len, ceiling);
        self.fade_gain = self.fade_gain.min(ceiling / peak.max(ceiling));
        self.fade_sum += self.fade_gain - self.fade_buf[self.fade_pos];
        self.fade_buf[self.fade_pos] = self.fade_gain;
        self.fade_pos += 1;
        if self.fade_pos == self.fade_len {
            self.fade_pos = 0;
            self.fade_sum = self.fade_buf[..self.fade_len].iter().sum();
        }
        (self.fade_sum / self.fade_len as f64).clamp(0., 1.)
    }
}

/// 4-phase, 12-tap/phase (48-tap) 4x oversampling FIR filter for 48 kHz true-peak detection
/// (ITU-R BS.1770-4 Annex 2 compliant 4x polyphase architecture, 6-frame group delay).
/// Phase 0 is the exact integer delay `hist[6]` (`x[t - 6]`); phases 1..=3 interpolate
/// `+1/4`, `+2/4`, and `+3/4` samples with unity DC gain per phase.
const TRUE_PEAK_TAPS: [[f64; TRUE_PEAK_TAPS_PER_PHASE]; 3] = [
    // Phase 1 (+1/4 sample, delay 5.75 frames)
    [
        -0.00315436405778696,
        0.01225534256424593,
        -0.03172678883704089,
        0.06744383150546393,
        -0.13392710172234765,
        0.32736497069832204,
        0.8533435658306957,
        -0.12033073184123082,
        0.03587404124246684,
        -0.00820995667829392,
        -0.00032027281101769,
        0.00138746410652341,
    ],
    // Phase 2 (+2/4 sample, delay 5.50 frames)
    [
        -0.00247669900800650,
        0.01058385986563484,
        -0.03094616893838737,
        0.0751082622912431,
        -0.17635456066684882,
        0.6240853064563647,
        0.6240853064563647,
        -0.17635456066684882,
        0.0751082622912431,
        -0.03094616893838737,
        0.01058385986563484,
        -0.00247669900800650,
    ],
    // Phase 3 (+3/4 sample, delay 5.25 frames)
    [
        0.00138746410652341,
        -0.00032027281101769,
        -0.00820995667829392,
        0.03587404124246684,
        -0.12033073184123082,
        0.8533435658306957,
        0.32736497069832204,
        -0.13392710172234765,
        0.06744383150546393,
        -0.03172678883704089,
        0.01225534256424593,
        -0.00315436405778696,
    ],
];

const TRUE_PEAK_TAPS_F32: [[f32; TRUE_PEAK_TAPS_PER_PHASE]; 3] = {
    let mut out = [[0.0_f32; TRUE_PEAK_TAPS_PER_PHASE]; 3];
    let mut p = 0;
    while p < 3 {
        let mut i = 0;
        while i < TRUE_PEAK_TAPS_PER_PHASE {
            out[p][i] = TRUE_PEAK_TAPS[p][i] as f32;
            i += 1;
        }
        p += 1;
    }
    out
};

/// Upper magnitude threshold for evaluating the 4x polyphase FIR in `f32`.
/// When every sample in the 12-frame history window satisfies `|x| <= f32::MAX * 0.25`,
/// both `(a + b)` (`<= 0.5 * f32::MAX`) and all phase accumulators (`< 0.5 * f32::MAX`)
/// remain strictly finite in `f32`. Larger finite samples activate the guarded `f64` path
/// for the full 12-frame lifetime of the sample in the ring buffer.
const TRUE_PEAK_F32_SAFE_MAX_BITS: u32 = (f32::MAX * 0.25).to_bits();

#[cfg(test)]
#[inline]
fn true_peak_4x_sample(hist: &mut [f64], sample: f64) -> f64 {
    hist.copy_within(0..TRUE_PEAK_TAPS_PER_PHASE - 1, 1);
    hist[0] = sample;
    let mut peak = hist[TRUE_PEAK_GROUP_DELAY as usize].abs();
    for taps in &TRUE_PEAK_TAPS {
        let mut acc = 0.0_f64;
        for (tap, &x) in taps.iter().zip(hist.iter()) {
            acc += tap * x;
        }
        peak = peak.max(acc.abs());
    }
    peak
}

#[cold]
#[inline(never)]
fn true_peak_4x_frame_f64(window: &[f32], channels: usize) -> f64 {
    let p0_row = &window[TRUE_PEAK_GROUP_DELAY as usize * channels
        ..(TRUE_PEAK_GROUP_DELAY as usize + 1) * channels];
    let mut peak = 0.0_f64;
    for ch in 0..channels {
        let mut ch_peak = (p0_row[ch] as f64).abs();
        for taps in &TRUE_PEAK_TAPS {
            let mut acc = 0.0_f64;
            for (i, &tap) in taps.iter().enumerate() {
                acc += tap * (window[i * channels + ch] as f64);
            }
            ch_peak = ch_peak.max(acc.abs());
        }
        peak = peak.max(ch_peak);
    }
    peak
}

/// Evaluates the 4x polyphase true-peak FIR across all channels for one frame using a
/// channel-contiguous Structure-of-Arrays (SoA) doubled ring buffer of `2 * 12` slots
/// (`history[slot * channels + ch]`).
///
/// Exploits Phase 2 symmetry (`t2[i] == t2[11 - i]`) and Phase 1 / Phase 3 mirror symmetry
/// (`t3[i] == t1[11 - i]`) so inner loops vectorize cleanly across channels, skips FIR
/// evaluation during sustained all-channel silence, and falls back to `f64` whenever any
/// sample in the 12-frame history window exceeds `f32::MAX * 0.25`.
#[inline]
fn true_peak_4x_frame(
    history: &mut [f32],
    write_pos: &mut usize,
    silent_frames: &mut usize,
    wide_frames: &mut usize,
    frame: &[f32],
) -> f64 {
    let channels = frame.len();
    if channels == 0 {
        return 0.0;
    }
    debug_assert!(channels <= 32);
    let mut or_abs_bits = 0_u32;
    let mut needs_wide = false;
    for &s in frame {
        let abs_bits = s.to_bits() & 0x7fff_ffff;
        or_abs_bits |= abs_bits;
        needs_wide |= abs_bits > TRUE_PEAK_F32_SAFE_MAX_BITS;
    }
    let is_silent = or_abs_bits == 0;
    if is_silent && *silent_frames >= TRUE_PEAK_TAPS_PER_PHASE {
        *wide_frames = 0;
        return 0.0;
    }

    let pos = if *write_pos == 0 {
        TRUE_PEAK_TAPS_PER_PHASE - 1
    } else {
        *write_pos - 1
    };
    *write_pos = pos;

    let slot_a = pos * channels;
    let slot_b = (pos + TRUE_PEAK_TAPS_PER_PHASE) * channels;
    if is_silent {
        history[slot_a..slot_a + channels].fill(0.0);
        history[slot_b..slot_b + channels].fill(0.0);
        *silent_frames += 1;
        *wide_frames = wide_frames.saturating_sub(1);
        if *silent_frames >= TRUE_PEAK_TAPS_PER_PHASE {
            return 0.0;
        }
    } else {
        history[slot_a..slot_a + channels].copy_from_slice(frame);
        history[slot_b..slot_b + channels].copy_from_slice(frame);
        *silent_frames = 0;
        if needs_wide {
            *wide_frames = TRUE_PEAK_TAPS_PER_PHASE;
        } else {
            *wide_frames = wide_frames.saturating_sub(1);
        }
    }

    let window = &history[slot_a..slot_b];
    if *wide_frames > 0 {
        return true_peak_4x_frame_f64(window, channels);
    }
    let mut p1_buf = [0.0_f32; 32];
    let mut p2_buf = [0.0_f32; 32];
    let mut p3_buf = [0.0_f32; 32];
    let p1 = &mut p1_buf[..channels];
    let p2 = &mut p2_buf[..channels];
    let p3 = &mut p3_buf[..channels];

    let t1 = &TRUE_PEAK_TAPS_F32[0];
    let t2 = &TRUE_PEAK_TAPS_F32[1];
    let half = TRUE_PEAK_TAPS_PER_PHASE / 2;
    for k in 0..half {
        let a_row = &window[k * channels..(k + 1) * channels];
        let b_row = &window[(TRUE_PEAK_TAPS_PER_PHASE - 1 - k) * channels
            ..(TRUE_PEAK_TAPS_PER_PHASE - k) * channels];
        let c1a = t1[k];
        let c1b = t1[TRUE_PEAK_TAPS_PER_PHASE - 1 - k];
        let c2 = t2[k];
        for ch in 0..channels {
            let a = a_row[ch];
            let b = b_row[ch];
            p2[ch] += c2 * (a + b);
            p1[ch] += c1a * a + c1b * b;
            p3[ch] += c1b * a + c1a * b;
        }
    }

    let p0_row = &window[TRUE_PEAK_GROUP_DELAY as usize * channels
        ..(TRUE_PEAK_GROUP_DELAY as usize + 1) * channels];
    let mut peak = 0.0_f32;
    for ch in 0..channels {
        let ch_peak = p0_row[ch]
            .abs()
            .max(p1[ch].abs())
            .max(p2[ch].abs())
            .max(p3[ch].abs());
        peak = peak.max(ch_peak);
    }
    peak as f64
}

#[derive(Clone, Copy, Default)]
struct Peak {
    index: u64,
    value: f64,
}

const LIVE_MAX_DELAY_FRAMES: usize = 48_000;
const LIVE_MAX_LOOKAHEAD_FRAMES: usize = 4_800;
const GAIN_RAMP_FRAMES: f64 = 2_400.0;
const XFADE_FRAMES: u32 = 256;
const LIVE_DIRTY_BIT: u8 = 0x80;
const LIVE_INDEX_MASK: u8 = 0x03;

/// Wait-free triple-buffered value handoff from control thread(s) to a single
/// audio thread. The audio thread never locks, allocates, or deallocates.
struct TripleBuffer<T> {
    slots: [std::cell::UnsafeCell<T>; 3],
    middle: std::sync::atomic::AtomicU8,
    back: std::sync::Mutex<u8>,
}

// SAFETY: Access to the three slot indices is strictly partitioned at all times:
// `back` is owned exclusively by the control thread (serialized by `back` mutex),
// `front` is owned exclusively by the audio thread (`Processor`), and `middle`
// is transferred atomically via `middle.swap()`. `T` is `Copy + Send`.
unsafe impl<T: Copy + Send> Sync for TripleBuffer<T> {}
unsafe impl<T: Copy + Send> Send for TripleBuffer<T> {}

impl<T: Copy + Send> TripleBuffer<T> {
    fn new(initial: T) -> Self {
        Self {
            slots: [
                std::cell::UnsafeCell::new(initial),
                std::cell::UnsafeCell::new(initial),
                std::cell::UnsafeCell::new(initial),
            ],
            middle: std::sync::atomic::AtomicU8::new(1),
            back: std::sync::Mutex::new(2),
        }
    }

    fn publish(&self, value: T) {
        let mut back = self.back.lock().unwrap_or_else(|e| e.into_inner());
        let idx = *back as usize;
        // SAFETY: `idx` is exclusively owned by the control thread while holding `back`.
        unsafe {
            *self.slots[idx].get() = value;
        }
        let prev = self
            .middle
            .swap(LIVE_DIRTY_BIT | *back, std::sync::atomic::Ordering::AcqRel);
        *back = prev & LIVE_INDEX_MASK;
    }

    #[inline]
    fn poll(&self, front: &mut u8) -> Option<T> {
        if (self.middle.load(std::sync::atomic::Ordering::Acquire) & LIVE_DIRTY_BIT) == 0 {
            return None;
        }
        let prev = self
            .middle
            .swap(*front, std::sync::atomic::Ordering::AcqRel);
        *front = prev & LIVE_INDEX_MASK;
        // SAFETY: `*front` is now exclusively owned by the audio thread.
        Some(unsafe { *self.slots[*front as usize].get() })
    }

    #[inline]
    fn poll_into(&self, front: &mut u8, destination: &mut T) -> bool {
        if (self.middle.load(std::sync::atomic::Ordering::Acquire) & LIVE_DIRTY_BIT) == 0 {
            return false;
        }
        let previous = self
            .middle
            .swap(*front, std::sync::atomic::Ordering::AcqRel);
        *front = previous & LIVE_INDEX_MASK;
        // SAFETY: `*front` is now exclusively owned by the audio thread.
        // Copy directly into the caller-owned slot. This avoids returning a large
        // `Config` by value from the writer hot path.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.slots[*front as usize].get(),
                destination as *mut T,
                1,
            );
        }
        true
    }
}

/// Wait-free triple-buffered parameter handoff from control thread to audio thread.
/// Audio thread never locks, allocates, or deallocates.
pub struct LiveControl {
    channels: u32,
    buffer: TripleBuffer<Config>,
}

impl LiveControl {
    fn new(initial: Config) -> Self {
        Self {
            channels: initial.channels,
            buffer: TripleBuffer::new(initial),
        }
    }

    pub fn publish(&self, config: Config) -> Result<(), String> {
        self.validate_update(&config)?;
        self.publish_prepared(config);
        Ok(())
    }

    pub(crate) fn validate_update(&self, config: &Config) -> Result<(), String> {
        config.validate()?;
        if config.channels != self.channels {
            return Err("Live DSP channel mismatch".into());
        }
        Ok(())
    }

    /// Control thread only. The reload owns a config validated against this handle.
    pub(crate) fn publish_prepared(&self, config: Config) {
        self.buffer.publish(config);
    }

    #[inline]
    fn poll_into(&self, front: &mut u8, destination: &mut Config) -> bool {
        self.buffer.poll_into(front, destination)
    }
}

/// Wait-free triple-buffered test signal handoff from control thread to audio thread.
/// Audio thread never locks, allocates, or deallocates.
pub struct TestSignalControl {
    channels: u32,
    buffer: TripleBuffer<TestSignalConfig>,
}

impl TestSignalControl {
    fn new(channels: u32) -> Self {
        Self {
            channels,
            buffer: TripleBuffer::new(TestSignalConfig::default()),
        }
    }

    pub fn publish(&self, config: TestSignalConfig) -> Result<(), String> {
        config.validate(self.channels)?;
        self.buffer.publish(config);
        Ok(())
    }

    #[inline]
    fn poll(&self, front: &mut u8) -> Option<TestSignalConfig> {
        self.buffer.poll(front)
    }
}

#[derive(Clone, Copy)]
struct SignalOscillator {
    waveform: u32,
    frequency_hz: f64,
    rng_state: u64,
    pink_b: [f64; 7],
    sine_phase: f64,
}

impl SignalOscillator {
    fn new(rng_state: u64) -> Self {
        Self {
            waveform: TEST_SIGNAL_WAVEFORM_PINK,
            frequency_hz: 1000.0,
            rng_state: rng_state | 1,
            pink_b: [0.0; 7],
            sine_phase: 0.0,
        }
    }

    #[inline]
    fn next_white(&mut self) -> f64 {
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        let y = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        // Map top 53 bits to [-1.0, 1.0]
        let unit = ((y >> 11) as f64) * (1.0 / ((1_u64 << 53) as f64));
        unit * 2.0 - 1.0
    }

    #[inline]
    fn next_raw_sample(&mut self, sample_rate: f64) -> f64 {
        match self.waveform {
            TEST_SIGNAL_WAVEFORM_WHITE => self.next_white(),
            TEST_SIGNAL_WAVEFORM_SINE => {
                let sample = self.sine_phase.sin();
                self.sine_phase += std::f64::consts::TAU * self.frequency_hz / sample_rate;
                if self.sine_phase >= std::f64::consts::TAU {
                    self.sine_phase -= std::f64::consts::TAU;
                }
                sample
            }
            _ => {
                // Paul Kellet's 7-stage IIR pinking filter, peak-clamped to [-1.0, 1.0]
                // so the -6 dBFS amplitude ceiling is strictly respected.
                let white = self.next_white();
                self.pink_b[0] = 0.99886 * self.pink_b[0] + white * 0.0555179;
                self.pink_b[1] = 0.99332 * self.pink_b[1] + white * 0.0750759;
                self.pink_b[2] = 0.96900 * self.pink_b[2] + white * 0.1538520;
                self.pink_b[3] = 0.86650 * self.pink_b[3] + white * 0.3104856;
                self.pink_b[4] = 0.55000 * self.pink_b[4] + white * 0.5329522;
                self.pink_b[5] = -0.7616 * self.pink_b[5] - white * 0.0168980;
                let pink = (self.pink_b[0]
                    + self.pink_b[1]
                    + self.pink_b[2]
                    + self.pink_b[3]
                    + self.pink_b[4]
                    + self.pink_b[5]
                    + self.pink_b[6]
                    + white * 0.5362)
                    * 0.11;
                self.pink_b[6] = white * 0.115926;
                pink.clamp(-1.0, 1.0)
            }
        }
    }
}

#[derive(Clone, Copy)]
struct OutgoingTestSignal {
    channel: usize,
    gain: f64,
    amplitude: f64,
    osc: SignalOscillator,
}

/// Real-time-safe in-pipeline signal generator supporting Pink Noise, White Noise,
/// and Sine Wave with 20 ms linear fade-in, fade-out, and channel-switch ramps.
struct TestSignalGenerator {
    sample_rate: f64,
    ramp_step: f64,
    active: bool,
    channel: usize,
    current_amplitude: f64,
    target_amplitude: f64,
    amplitude_step: f64,
    program_gain: f64,
    target_program_gain: f64,
    gen_gain: f64,
    target_gen_gain: f64,
    osc: SignalOscillator,
    outgoing: Option<OutgoingTestSignal>,
}

impl TestSignalGenerator {
    fn new(sample_rate: u32) -> Self {
        let sr = (sample_rate.max(1)) as f64;
        let ramp_frames = (sr * TEST_SIGNAL_RAMP_MS * 0.001).round().max(1.0);
        let default_amp = 10.0_f64.powf(TEST_SIGNAL_DEFAULT_LEVEL_DBFS / 20.0);
        Self {
            sample_rate: sr,
            ramp_step: 1.0 / ramp_frames,
            active: false,
            channel: 0,
            current_amplitude: default_amp,
            target_amplitude: default_amp,
            amplitude_step: 0.0,
            program_gain: 1.0,
            target_program_gain: 1.0,
            gen_gain: 0.0,
            target_gen_gain: 0.0,
            osc: SignalOscillator::new(0x9E37_79B9_7F4A_7C15),
            outgoing: None,
        }
    }

    #[inline]
    fn is_active_or_ramping(&self) -> bool {
        self.active || self.program_gain < 1.0 || self.gen_gain > 0.0 || self.outgoing.is_some()
    }

    fn stop(&mut self) {
        self.active = false;
        self.target_program_gain = 1.0;
        self.target_gen_gain = 0.0;
    }

    fn apply_config(&mut self, cfg: TestSignalConfig, channels: usize) {
        if cfg.active == 0 {
            self.stop();
            return;
        }
        let target_ch = (cfg.channel as usize).min(channels.saturating_sub(1));
        let clamped_db = cfg
            .level_dbfs
            .clamp(TEST_SIGNAL_MIN_LEVEL_DBFS, TEST_SIGNAL_MAX_LEVEL_DBFS);
        let max_amp = 10.0_f64.powf(TEST_SIGNAL_MAX_LEVEL_DBFS / 20.0);
        let target_amp = 10.0_f64.powf(clamped_db / 20.0).min(max_amp);
        let target_freq = cfg
            .frequency_hz
            .clamp(TEST_SIGNAL_MIN_FREQ_HZ, TEST_SIGNAL_MAX_FREQ_HZ);
        let target_waveform = cfg.waveform.min(TEST_SIGNAL_WAVEFORM_SINE);

        let was_active = self.active || self.gen_gain > 0.0;
        if was_active && target_ch != self.channel {
            self.outgoing = Some(OutgoingTestSignal {
                channel: self.channel,
                gain: self.gen_gain,
                amplitude: self.current_amplitude.min(max_amp),
                osc: self.osc,
            });
            self.channel = target_ch;
            self.gen_gain = 0.0;
            self.current_amplitude = target_amp;
            self.target_amplitude = target_amp;
            self.amplitude_step = 0.0;
            let next_seed = self
                .osc
                .rng_state
                .wrapping_add(0x9E37_79B9_7F4A_7C15)
                .max(1);
            self.osc = SignalOscillator {
                waveform: target_waveform,
                frequency_hz: target_freq,
                rng_state: next_seed | 1,
                pink_b: [0.0; 7],
                sine_phase: 0.0,
            };
        } else {
            self.channel = target_ch;
            if !was_active {
                self.current_amplitude = target_amp;
                self.target_amplitude = target_amp;
                self.amplitude_step = 0.0;
                self.osc.sine_phase = 0.0;
            } else if (target_amp - self.current_amplitude).abs() > f64::EPSILON {
                self.target_amplitude = target_amp;
                self.amplitude_step = (target_amp - self.current_amplitude).abs() * self.ramp_step;
            }
            self.osc.waveform = target_waveform;
            self.osc.frequency_hz = target_freq;
        }
        self.active = true;
        self.target_program_gain = 0.0;
        self.target_gen_gain = 1.0;
    }

    fn apply_to_buffer(
        &mut self,
        samples: &mut [f32],
        mut dry_out: Option<&mut [f32]>,
        channels: usize,
    ) {
        let step = self.ramp_step;
        let max_amp = 10.0_f64.powf(TEST_SIGNAL_MAX_LEVEL_DBFS / 20.0);
        for (f_idx, frame) in samples.chunks_exact_mut(channels).enumerate() {
            // Advance program audio mute/unmute ramp
            if self.program_gain != self.target_program_gain {
                let delta = self.target_program_gain - self.program_gain;
                if delta.abs() <= step {
                    self.program_gain = self.target_program_gain;
                } else {
                    self.program_gain += delta.clamp(-step, step);
                }
            }
            // Advance active generator ramp
            if self.gen_gain != self.target_gen_gain {
                let delta = self.target_gen_gain - self.gen_gain;
                if delta.abs() <= step {
                    self.gen_gain = self.target_gen_gain;
                } else {
                    self.gen_gain += delta.clamp(-step, step);
                }
            }
            // Advance amplitude ramp
            if self.current_amplitude != self.target_amplitude {
                let delta = self.target_amplitude - self.current_amplitude;
                if delta.abs() <= self.amplitude_step || self.amplitude_step <= 0.0 {
                    self.current_amplitude = self.target_amplitude;
                } else {
                    self.current_amplitude +=
                        delta.clamp(-self.amplitude_step, self.amplitude_step);
                }
            }
            // Advance outgoing channel fade-out ramp (on channel switch)
            if let Some(ref mut out) = self.outgoing {
                if out.gain <= step {
                    self.outgoing = None;
                } else {
                    out.gain -= step;
                }
            }

            let amp = self.current_amplitude.min(max_amp);
            let prog = self.program_gain;

            if prog == 0.0 {
                frame.fill(0.0);
            } else if prog < 1.0 {
                for s in frame.iter_mut() {
                    *s = (*s as f64 * prog) as f32;
                }
            }
            if let Some(ref mut dry_buf) = dry_out {
                dry_buf[f_idx * channels..(f_idx + 1) * channels].copy_from_slice(frame);
            }

            if self.gen_gain > 0.0 && self.channel < channels {
                let raw = self.osc.next_raw_sample(self.sample_rate);
                let gen_sample = raw * amp * self.gen_gain;
                frame[self.channel] = (frame[self.channel] as f64 + gen_sample) as f32;
            }
            if let Some(ref mut out) = self.outgoing
                && out.gain > 0.0
                && out.channel < channels
            {
                let out_raw = out.osc.next_raw_sample(self.sample_rate);
                let out_amp = out.amplitude.min(max_amp);
                let out_sample = out_raw * out_amp * out.gain;
                frame[out.channel] = (frame[out.channel] as f64 + out_sample) as f32;
            }
        }
    }
}

#[derive(Clone, Copy)]
struct LiveBufferLimits {
    tp_history_len: usize,
    peaks_len: usize,
    smooth_buf_len: usize,
}

#[derive(Clone, Copy)]
struct DerivedOutputParams {
    max_delay: u32,
    limiter_active: bool,
    lookahead: u32,
    use_true_peak: bool,
    peak_window: u32,
    smooth_len: usize,
    release: f64,
}

impl DerivedOutputParams {
    fn from_config(config: &Config, limits: Option<LiveBufferLimits>, binaural: bool) -> Self {
        let channels = config.channels as usize;
        let bypassed = config.bypass != 0;
        let max_delay = if bypassed {
            0
        } else {
            config.delay_frames[..channels]
                .iter()
                .copied()
                .max()
                .unwrap_or(0)
        };
        let limiter_active = config.limiter != 0 && !bypassed;
        let lookahead = if limiter_active {
            config.lookahead_frames
        } else {
            0
        };
        let has_tp_capacity = limits
            .map(|l| l.tp_history_len >= channels * TRUE_PEAK_RING_SLOTS)
            .unwrap_or(true);
        let use_true_peak = limiter_active && lookahead >= TRUE_PEAK_GROUP_DELAY && has_tp_capacity;
        let guard = binaural && use_true_peak && lookahead >= BINAURAL_MIN_LOOKAHEAD;
        let effective_lookahead = if guard {
            // The oldest input must still have a complete attack ramp left
            // when the newest sample of its FIR window becomes available.
            lookahead - (BINAURAL_TAPS as u32 - 1)
        } else if use_true_peak {
            lookahead - TRUE_PEAK_GROUP_DELAY
        } else {
            0
        };
        let raw_peak_window = if use_true_peak && !guard {
            effective_lookahead
        } else {
            lookahead
        };
        let peak_window = match limits {
            Some(l) => raw_peak_window.min(l.peaks_len.saturating_sub(1) as u32),
            None => raw_peak_window,
        };
        let smooth_len = if limiter_active && effective_lookahead > 0 {
            let raw_smooth_len = effective_lookahead as usize + 1;
            match limits {
                Some(l) => raw_smooth_len.min(l.smooth_buf_len),
                None => raw_smooth_len,
            }
        } else {
            0
        };
        let release = if config.release_ms == 0. {
            0.
        } else {
            (-1.0 / (config.release_ms * 0.001 * 48000.)).exp()
        };
        Self {
            max_delay,
            limiter_active,
            lookahead,
            use_true_peak,
            peak_window,
            smooth_len,
            release,
        }
    }
}

pub struct Processor {
    meter: Option<std::sync::Arc<crate::limiter_control::Meter>>,
    live: Option<std::sync::Arc<LiveControl>>,
    live_front: u8,
    live_conv: Option<std::sync::Arc<crate::convolution::ConvolutionLiveControl>>,
    conv: Option<Box<crate::convolution::ConvolverBank>>,
    conv_prev: Option<Box<crate::convolution::ConvolverBank>>,
    conv_mix: f64,
    target_conv_mix: f64,
    conv_xfade_left: u32,
    conv_dirty: bool,
    conv_pending_retire: bool,
    // Dedicated stereo HpTF slot. It is intentionally separate from the
    // user convolution bank so a calibration snapshot cannot clobber a FIR.
    pub(crate) hptf_conv: Option<Box<crate::convolution::ConvolverBank>>,
    pub(crate) hptf_prev: Option<Box<crate::convolution::ConvolverBank>>,
    pub(crate) hptf_live: Option<std::sync::Arc<crate::convolution::ConvolutionLiveControl>>,
    pub(crate) hptf_mix: f64,
    pub(crate) target_hptf_mix: f64,
    pub(crate) hptf_xfade_left: u32,
    pub(crate) hptf_pending_retire: bool,
    pub(crate) hptf_dirty: bool,
    pub(crate) hptf_gate: [f32; 2],
    test_signal: Option<std::sync::Arc<TestSignalControl>>,
    test_signal_front: u8,
    test_gen: TestSignalGenerator,
    boost_db: f64,
    boost_linear: f64,
    current_master: f64,
    master_step: f64,
    current_trim: [f64; 32],
    trim_step: [f64; 32],
    bypass_mix: f64,
    target_bypass_mix: f64,
    prev_delay_frames: [u32; 32],
    delay_xfade_left: u32,
    delay_valid_frames: u64,
    prev_lookahead: u32,
    prev_limiter_active: bool,
    prev_limiter_envelope: f64,
    prev_limiter_ceiling: f64,
    lookahead_xfade_left: u32,
    pending_valid_frames: u64,
    serial_pending_valid_frames: u64,
    reprime_pending_on_dry: bool,
    limit_threshold: f64,
    pre_peak: f64,
    post_peak: f64,
    peak_hold: f64,
    max_reduction: f64,
    window_frames: u64,
    limited_frames: u64,
    window_min_envelope: f64,
    // Keep the large ABI config off the writer stack. Live updates are copied
    // into the reusable `live_next` box and then swapped with this box.
    config: Box<Config>,
    live_next: Option<Box<Config>>,
    eq: Box<EqState>,
    eq_tile: Box<[f64]>,
    conv_tile: Box<[f32]>,
    dry_tile: Box<[f32]>,
    delay: Vec<f32>,
    pending: Vec<f32>,
    peaks: Vec<Peak>,
    binaural_guard: Option<Box<BinauralPeakGuard>>,
    tp_history: Vec<f32>,
    tp_write_pos: usize,
    tp_silent_frames: usize,
    tp_wide_frames: usize,
    smooth_buf: Vec<f64>,
    smooth_len: usize,
    smooth_pos: usize,
    smooth_sum: f64,
    use_true_peak: bool,
    peak_window: u32,
    max_delay: u32,
    lookahead: u32,
    frame: u64,
    peak_head: usize,
    peak_count: usize,
    release_gain: f64,
    envelope: f64,
    release: f64,
    finishing: bool,
    tail_left: u32,
    has_input: bool,
    master_is_ceiling: bool,
}
#[derive(Clone, Copy)]
struct PreDelayFrameState {
    tile_frames: usize,
    f_idx: usize,
    steady_conv: bool,
    steady_eq: bool,
    eq_active: bool,
    conv_active: bool,
    conv_swap_active: bool,
    conv_xfade_t: f64,
    boost: f64,
}
#[derive(Clone, Copy)]
struct BlockRingSetup {
    target_boost: f64,
    use_delay_ring: bool,
    delay_len: usize,
    delay_write: usize,
    use_pending_ring: bool,
    pending_len: usize,
    pending_write: usize,
}
#[derive(Clone, Copy)]
struct LookaheadCrossfadeParams {
    new_env: f64,
    pending_write: usize,
    pending_len: usize,
    check_pending_ring: bool,
    envelope_ref: f64,
    ceiling: f64,
    la_t: f64,
}

impl Processor {
    pub fn new(config: Config) -> Result<Self, String> {
        Self::new_for_output(config, false)
    }

    pub(crate) fn new_for_output(config: Config, binaural: bool) -> Result<Self, String> {
        config.validate()?;
        // The binaural FIR sidechain needs the full 38-tap attack window plus
        // its 8-frame smoothing margin.  Accepting a shorter live value would
        // silently disable BinauralPeakGuard and reintroduce an inter-sample
        // peak escape.  Clamp only the active binaural limiter path so legacy
        // stereo and explicit bypass retain their zero-lookahead semantics.
        let mut config = config;
        // A literal zero is the caller's explicit no-delay/sample-peak mode.
        // Clamp positive short delays so the binaural guard cannot be
        // accidentally disabled while preserving the legacy zero-lookahead
        // contract used by existing hosts.
        if binaural && config.limiter != 0 && config.bypass == 0 && config.lookahead_frames > 0 {
            config.lookahead_frames = config.lookahead_frames.max(BINAURAL_MIN_LOOKAHEAD);
        }
        let channels = config.channels as usize;
        if binaural && channels != 2 {
            return Err("Binaural output requires stereo".into());
        }
        let derived = DerivedOutputParams::from_config(&config, None, binaural);
        let bypass_mix = if config.bypass != 0 { 1.0 } else { 0.0 };
        let mut current_trim = config.trim;
        for (ch, slot) in current_trim.iter_mut().enumerate().take(channels) {
            *slot = config.effective_trim(ch);
        }
        Ok(Self {
            meter: None,
            live: None,
            live_front: 0,
            live_conv: None,
            conv: None,
            conv_prev: None,
            conv_mix: 0.,
            target_conv_mix: 0.,
            conv_xfade_left: 0,
            conv_dirty: false,
            conv_pending_retire: false,
            hptf_conv: None,
            hptf_prev: None,
            hptf_live: None,
            hptf_mix: 0.,
            target_hptf_mix: 0.,
            hptf_xfade_left: 0,
            hptf_pending_retire: false,
            hptf_dirty: false,
            hptf_gate: [1., 1.],
            test_signal: None,
            test_signal_front: 0,
            test_gen: TestSignalGenerator::new(config.sample_rate),
            boost_db: 0.,
            boost_linear: 1.,
            current_master: config.master,
            master_step: 0.,
            current_trim,
            trim_step: [0.; 32],
            bypass_mix,
            target_bypass_mix: bypass_mix,
            prev_delay_frames: config.delay_frames,
            delay_xfade_left: 0,
            delay_valid_frames: 0,
            prev_lookahead: derived.lookahead,
            prev_limiter_active: derived.limiter_active,
            prev_limiter_envelope: 1.0,
            prev_limiter_ceiling: config.ceiling,
            lookahead_xfade_left: 0,
            pending_valid_frames: 0,
            serial_pending_valid_frames: 0,
            reprime_pending_on_dry: false,
            limit_threshold: 10f64.powf(-0.1 / 20.),
            pre_peak: 0.,
            post_peak: 0.,
            peak_hold: 0.,
            max_reduction: 0.,
            window_frames: 0,
            limited_frames: 0,
            window_min_envelope: 1.,
            eq: EqState::new(&config),
            eq_tile: vec![0.0_f64; EQ_TILE_FRAMES * channels].into_boxed_slice(),
            conv_tile: vec![0.0_f32; EQ_TILE_FRAMES * channels].into_boxed_slice(),
            dry_tile: vec![0.0_f32; EQ_TILE_FRAMES * channels].into_boxed_slice(),
            config: Box::new(config),
            live_next: None,
            delay: vec![
                0.;
                if derived.max_delay == 0 {
                    0
                } else {
                    (derived.max_delay as usize + 1) * channels
                }
            ],
            pending: vec![
                0.;
                if derived.lookahead == 0 {
                    0
                } else {
                    (derived.lookahead as usize + 1) * channels
                }
            ],
            peaks: vec![
                Peak::default();
                if derived.limiter_active {
                    derived.peak_window as usize + 1
                } else {
                    0
                }
            ],
            binaural_guard: binaural.then(|| Box::new(BinauralPeakGuard::new())),
            tp_history: vec![
                0.0_f32;
                if derived.use_true_peak {
                    channels * TRUE_PEAK_RING_SLOTS
                } else {
                    0
                }
            ],
            tp_write_pos: 0,
            tp_silent_frames: TRUE_PEAK_TAPS_PER_PHASE,
            tp_wide_frames: 0,
            smooth_buf: vec![1.; derived.smooth_len],
            smooth_len: derived.smooth_len,
            smooth_pos: 0,
            smooth_sum: derived.smooth_len as f64,
            use_true_peak: derived.use_true_peak,
            peak_window: derived.peak_window,
            max_delay: derived.max_delay,
            lookahead: derived.lookahead,
            frame: 0,
            peak_head: 0,
            peak_count: 0,
            release_gain: 1.,
            envelope: 1.,
            release: derived.release,
            finishing: false,
            tail_left: 0,
            has_input: false,
            master_is_ceiling: false,
        })
    }

    /// Pre-allocates full live ring capacity on the control thread and returns
    /// the wait-free `LiveControl` handle used to push DSP updates while running.
    pub fn attach_live_control(&mut self) -> std::sync::Arc<LiveControl> {
        let channels = self.channels();
        let delay_needed = (LIVE_MAX_DELAY_FRAMES + 1) * channels;
        if self.delay.len() < delay_needed {
            self.delay.resize(delay_needed, 0.);
        }
        let pending_needed = (LIVE_MAX_LOOKAHEAD_FRAMES + 1) * channels;
        if self.pending.len() < pending_needed {
            self.pending.resize(pending_needed, 0.);
        }
        let peaks_needed = LIVE_MAX_LOOKAHEAD_FRAMES + 1;
        if self.peaks.len() < peaks_needed {
            self.peaks.resize(peaks_needed, Peak::default());
        }
        let tp_needed = channels * TRUE_PEAK_RING_SLOTS;
        if self.tp_history.len() < tp_needed {
            self.tp_history.resize(tp_needed, 0.0_f32);
        }
        let smooth_needed = LIVE_MAX_LOOKAHEAD_FRAMES + 1;
        if self.smooth_buf.len() < smooth_needed {
            self.smooth_buf.resize(smooth_needed, 1.);
        }
        if let Some(guard) = self.binaural_guard.as_mut() {
            guard.fade_buf.resize(smooth_needed, 1.);
        }
        if self.live_next.is_none() {
            self.live_next = Some(Box::new(*self.config));
        }
        let control = std::sync::Arc::new(LiveControl::new(*self.config));
        self.live = Some(std::sync::Arc::clone(&control));
        self.live_front = 0;
        control
    }

    /// Control thread only: sets the initial multichannel FIR convolver bank before streaming starts.
    pub fn set_convolution(
        &mut self,
        bank: Option<Box<crate::convolution::ConvolverBank>>,
    ) -> Result<(), crate::convolution::ConvolutionError> {
        if let Some(ref b) = bank
            && b.channels() != self.channels()
        {
            return Err(crate::convolution::ConvolutionError::new(
                crate::convolution::ERR_CHANNEL_MISMATCH,
                format!(
                    "Convolution channel count {} does not match processor {}",
                    b.channels(),
                    self.channels()
                ),
            ));
        }
        self.set_prepared_convolution(bank);
        Ok(())
    }

    /// Initial attachment before the writer takes the validated native pool sink.
    pub(crate) fn set_prepared_convolution(
        &mut self,
        bank: Option<Box<crate::convolution::ConvolverBank>>,
    ) {
        let active = bank.as_ref().is_some_and(|b| b.enabled());
        self.conv = bank;
        self.conv_prev = None;
        self.conv_mix = if active { 1.0 } else { 0.0 };
        self.target_conv_mix = self.conv_mix;
        self.conv_xfade_left = 0;
        self.conv_dirty = false;
        self.conv_pending_retire = false;
    }

    /// Control thread only: sets the dedicated stereo HpTF bank. The bank is
    /// kept independent from the user FIR path and is published atomically by
    /// the existing output-pool handoff.
    pub(crate) fn set_prepared_hptf(
        &mut self,
        bank: Option<Box<crate::convolution::ConvolverBank>>,
    ) {
        self.hptf_conv = bank;
        self.hptf_prev = None;
        self.hptf_mix = if self.hptf_conv.as_ref().is_some_and(|b| b.enabled()) {
            1.0
        } else {
            0.0
        };
        self.target_hptf_mix = self.hptf_mix;
        self.hptf_xfade_left = 0;
        self.hptf_pending_retire = false;
        self.hptf_dirty = false;
    }

    /// Control thread only: attaches a wait-free HpTF snapshot handoff.
    pub(crate) fn attach_live_hptf(
        &mut self,
    ) -> std::sync::Arc<crate::convolution::ConvolutionLiveControl> {
        if let Some(existing) = &self.hptf_live {
            return std::sync::Arc::clone(existing);
        }
        let control = std::sync::Arc::new(crate::convolution::ConvolutionLiveControl::new(2));
        self.hptf_live = Some(std::sync::Arc::clone(&control));
        control
    }

    /// Block-level HpTF gate supplied by the binaural renderer. The values are
    /// clamped here so downstream callers can interpolate safely in the audio
    /// loop without additional validation.
    pub(crate) fn set_hptf_gate(&mut self, gate: [f32; 2]) {
        self.hptf_gate = [gate[0].clamp(0.0, 1.0), gate[1].clamp(0.0, 1.0)];
    }

    /// Control thread only: attaches wait-free live convolution handoff handle.
    pub fn attach_live_convolution(
        &mut self,
    ) -> std::sync::Arc<crate::convolution::ConvolutionLiveControl> {
        if let Some(ref existing) = self.live_conv {
            return std::sync::Arc::clone(existing);
        }
        let control = std::sync::Arc::new(crate::convolution::ConvolutionLiveControl::new(
            self.channels(),
        ));
        self.live_conv = Some(std::sync::Arc::clone(&control));
        control
    }

    #[inline]
    fn active_conv_tail_frames(&self) -> u32 {
        if self.conv_mix == 0.0 && self.target_conv_mix == 0.0 {
            return 0;
        }
        let main_tail = self.conv.as_ref().map_or(0, |b| b.tail_frames());
        let tail = if self.conv_xfade_left > 0 {
            let prev_tail = self
                .conv_prev
                .as_ref()
                .map_or(0, |b| b.tail_frames())
                .min(self.conv_xfade_left);
            main_tail.max(prev_tail)
        } else {
            main_tail
        };
        if self.target_conv_mix == 0.0 {
            // `process_unchecked` decrements `conv_mix` by `1 / XFADE_FRAMES` before mixing
            // each frame, so the step that lands on `0.0` is already silent.
            let audible_fade_frames =
                ((self.conv_mix * XFADE_FRAMES as f64).ceil() as u32).saturating_sub(1);
            tail.min(audible_fade_frames)
        } else {
            tail
        }
    }

    #[inline]
    fn has_active_convolution(&self) -> bool {
        self.conv.is_some() && (self.conv_mix > 0.0 || self.target_conv_mix > 0.0)
    }

    #[inline]
    fn active_hptf_tail_frames(&self) -> u32 {
        if self.hptf_mix == 0.0 && self.target_hptf_mix == 0.0 {
            return 0;
        }
        let main_tail = self.hptf_conv.as_ref().map_or(0, |bank| bank.tail_frames());
        let tail = if self.hptf_xfade_left > 0 {
            let prev_tail = self
                .hptf_prev
                .as_ref()
                .map_or(0, |bank| bank.tail_frames())
                .min(self.hptf_xfade_left);
            main_tail.max(prev_tail)
        } else {
            main_tail
        };
        if self.target_hptf_mix == 0.0 {
            let audible_fade_frames =
                ((self.hptf_mix * XFADE_FRAMES as f64).ceil() as u32).saturating_sub(1);
            tail.min(audible_fade_frames)
        } else {
            tail
        }
    }

    #[inline]
    fn has_active_hptf(&self) -> bool {
        self.hptf_conv.is_some() && (self.hptf_mix > 0.0 || self.target_hptf_mix > 0.0)
    }

    /// Attaches a wait-free `TestSignalControl` handle for transient speaker
    /// verification signals without altering persisted `Config` ABI v2.
    pub fn attach_test_signal_control(&mut self) -> std::sync::Arc<TestSignalControl> {
        let control = std::sync::Arc::new(TestSignalControl::new(self.config.channels));
        self.test_signal = Some(std::sync::Arc::clone(&control));
        self.test_signal_front = 0;
        control
    }

    fn poll_test_signal(&mut self) {
        let Some(control) = self.test_signal.as_ref() else {
            return;
        };
        let Some(next) = control.poll(&mut self.test_signal_front) else {
            return;
        };
        if self.config.bypass != 0 {
            self.test_gen.stop();
            return;
        }
        let channels = self.channels();
        self.test_gen.apply_config(next, channels);
    }

    fn is_settled(&self) -> bool {
        if self.current_master != self.config.master
            || self.bypass_mix != self.target_bypass_mix
            || self.conv_mix != self.target_conv_mix
            || self.conv_xfade_left != 0
            || self.hptf_mix != self.target_hptf_mix
            || self.hptf_xfade_left != 0
            || self.delay_xfade_left != 0
            || self.lookahead_xfade_left != 0
            || !self.eq.is_settled()
        {
            return false;
        }
        let channels = self.channels();
        for ch in 0..channels {
            if self.current_trim[ch] != self.config.effective_trim(ch) {
                return false;
            }
        }
        true
    }

    fn poll_live_convolution(&mut self) {
        if self.conv_xfade_left > 0 {
            // Coalesce updates arriving during an in-flight IR crossfade in `live_conv.pending`
            // so the outgoing bank is never dropped mid-fade and at most two ConvolverBanks run
            // concurrently on the audio thread.
            return;
        }
        let Some(live_conv) = self.live_conv.as_ref() else {
            return;
        };
        let Some(next_bank) = live_conv.poll() else {
            return;
        };
        let next_active = next_bank.as_ref().is_some_and(|b| b.enabled());
        if next_active {
            let incoming = next_bank.unwrap();
            let same_ir = self.conv.as_ref().is_some_and(|active| {
                active.enabled() && active.fingerprint() == incoming.fingerprint()
            });
            if same_ir {
                // Unchanged IR: reuse active bank and preserve delay/FDL history.
                live_conv.retire(incoming);
                self.target_conv_mix = 1.0;
                self.conv_pending_retire = false;
            } else if self.conv.is_some() && self.conv_mix > 0.0 {
                // Active IR replacement: crossfade smoothly from old bank to new bank.
                if let Some(older_bank) = self.conv_prev.take() {
                    live_conv.retire(older_bank);
                }
                self.conv_prev = self.conv.take();
                self.conv = Some(incoming);
                self.conv_xfade_left = XFADE_FRAMES;
                self.target_conv_mix = 1.0;
                self.conv_dirty = false;
                self.conv_pending_retire = false;
            } else {
                if let Some(old_bank) = self.conv.take() {
                    live_conv.retire(old_bank);
                }
                if let Some(prev_bank) = self.conv_prev.take() {
                    live_conv.retire(prev_bank);
                }
                self.conv = Some(incoming);
                self.conv_xfade_left = 0;
                self.conv_mix = 0.0;
                self.target_conv_mix = 1.0;
                self.conv_dirty = false;
                self.conv_pending_retire = false;
            }
        } else {
            // Disabling: retire the unused incoming bank (if any) on the control thread later
            // and smoothly fade out the active bank over XFADE_FRAMES before retiring it.
            if let Some(unused) = next_bank {
                live_conv.retire(unused);
            }
            self.target_conv_mix = 0.0;
            if self.conv_mix == 0.0 {
                if let Some(old_bank) = self.conv.take() {
                    live_conv.retire(old_bank);
                }
                if let Some(prev_bank) = self.conv_prev.take() {
                    live_conv.retire(prev_bank);
                }
                self.conv_xfade_left = 0;
                self.conv_dirty = false;
                self.conv_pending_retire = false;
            } else {
                self.conv_pending_retire = true;
            }
        }
    }

    fn poll_live_hptf(&mut self) {
        if self.hptf_xfade_left > 0 {
            return;
        }
        let Some(live) = self.hptf_live.as_ref() else {
            return;
        };
        let Some(next) = live.poll() else {
            return;
        };
        let active = next.as_ref().is_some_and(|bank| bank.enabled());
        if active {
            let incoming = next.unwrap();
            if self
                .hptf_conv
                .as_ref()
                .is_some_and(|old| old.enabled() && old.fingerprint() == incoming.fingerprint())
            {
                live.retire(incoming);
                self.target_hptf_mix = 1.0;
                self.hptf_pending_retire = false;
            } else if self.hptf_conv.is_some() && self.hptf_mix > 0.0 {
                if let Some(prev) = self.hptf_prev.take() {
                    live.retire(prev);
                }
                self.hptf_prev = self.hptf_conv.take();
                self.hptf_conv = Some(incoming);
                self.hptf_xfade_left = XFADE_FRAMES;
                self.target_hptf_mix = 1.0;
                self.hptf_dirty = false;
                self.hptf_pending_retire = false;
            } else {
                if let Some(old) = self.hptf_conv.take() {
                    live.retire(old);
                }
                if let Some(prev) = self.hptf_prev.take() {
                    live.retire(prev);
                }
                self.hptf_conv = Some(incoming);
                self.hptf_mix = 0.0;
                self.target_hptf_mix = 1.0;
                self.hptf_dirty = false;
                self.hptf_pending_retire = false;
            }
        } else {
            if let Some(unused) = next {
                live.retire(unused);
            }
            self.target_hptf_mix = 0.0;
            if self.hptf_mix == 0.0 {
                if let Some(old) = self.hptf_conv.take() {
                    live.retire(old);
                }
                if let Some(prev) = self.hptf_prev.take() {
                    live.retire(prev);
                }
                self.hptf_pending_retire = false;
                self.hptf_dirty = false;
            } else {
                self.hptf_pending_retire = true;
            }
        }
    }

    /// Clears stale FIR convolution history and settles any in-progress bank swap
    /// or fade while the wet path is completely inaudible under full bypass.
    /// Wait-free and allocation-free on the audio thread.
    fn clear_convolution_for_full_bypass(&mut self) {
        if self.hptf_mix != self.target_hptf_mix {
            self.hptf_mix = self.target_hptf_mix;
        }
        if self.target_hptf_mix == 0.0 {
            self.hptf_mix = 0.0;
            self.hptf_xfade_left = 0;
            self.hptf_pending_retire = false;
            self.hptf_dirty = false;
            if let Some(live) = self.hptf_live.as_ref() {
                if let Some(old) = self.hptf_conv.take() {
                    live.retire(old);
                }
                if let Some(prev) = self.hptf_prev.take() {
                    live.retire(prev);
                }
            } else {
                // Without a live retire queue, keep the banks owned by the
                // processor and clear their delay lines. Dropping a bank here
                // would free its heap allocation on the audio thread.
                if let Some(bank) = self.hptf_conv.as_mut() {
                    bank.reset();
                }
                if let Some(bank) = self.hptf_prev.as_mut() {
                    bank.reset();
                }
            }
        } else {
            if let Some(live) = self.hptf_live.as_ref() {
                if let Some(prev) = self.hptf_prev.take() {
                    live.retire(prev);
                }
            } else if let Some(prev) = self.hptf_prev.as_mut() {
                prev.reset();
            }
            self.hptf_xfade_left = 0;
            if self.hptf_dirty {
                if let Some(bank) = self.hptf_conv.as_mut() {
                    bank.reset();
                }
                self.hptf_dirty = false;
            }
        }
        for _ in 0..2 {
            if self.conv_mix != self.target_conv_mix {
                self.conv_mix = self.target_conv_mix;
            }
            if self.target_conv_mix == 0.0 {
                if let Some(live_conv) = self.live_conv.as_ref() {
                    if let Some(old_bank) = self.conv.take() {
                        live_conv.retire(old_bank);
                    }
                    if let Some(prev_bank) = self.conv_prev.take() {
                        live_conv.retire(prev_bank);
                    }
                } else {
                    self.conv = None;
                    self.conv_prev = None;
                }
                self.conv_xfade_left = 0;
                self.conv_dirty = false;
                self.conv_pending_retire = false;
                return;
            }
            let had_swap = self.conv_xfade_left > 0 || self.conv_prev.is_some();
            if had_swap {
                if let Some(prev_bank) = self.conv_prev.take()
                    && let Some(live_conv) = self.live_conv.as_ref()
                {
                    live_conv.retire(prev_bank);
                }
                self.conv_xfade_left = 0;
            }
            if self.conv_dirty {
                if let Some(bank) = self.conv.as_mut() {
                    bank.reset();
                }
                self.conv_dirty = false;
            }
            if had_swap && !self.finishing {
                // Drain any bank coalesced in `live_conv.pending` while the swap was in flight.
                self.poll_live_convolution();
                if self.conv_mix != self.target_conv_mix
                    || self.conv_xfade_left > 0
                    || self.conv_prev.is_some()
                    || (self.target_conv_mix == 0.0
                        && (self.conv.is_some() || self.conv_pending_retire))
                {
                    continue;
                }
            }
            return;
        }
    }

    fn poll_live_config(&mut self) {
        self.poll_live_convolution();
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let Some(mut next) = self.live_next.take() else {
            return;
        };
        if !live.poll_into(&mut self.live_front, &mut next) {
            self.live_next = Some(next);
            return;
        }
        self.apply_live_config(&mut next);
        // Reuse the old config allocation for the next handoff. Swapping boxes
        // keeps the 17 KiB ABI value out of the writer stack and avoids any
        // hot-path allocation or deallocation.
        std::mem::swap(&mut self.config, &mut next);
        self.live_next = Some(next);
    }

    fn prime_limiter_state_from_pending(
        &mut self,
        derived: DerivedOutputParams,
        ceiling: f64,
        holding_full_bypass: bool,
        preserve_release_gain: bool,
    ) {
        self.peak_head = 0;
        self.peak_count = 0;
        self.tp_history.fill(0.0);
        self.tp_write_pos = 0;
        self.tp_silent_frames = TRUE_PEAK_TAPS_PER_PHASE;
        self.tp_wide_frames = 0;
        if let Some(guard) = self.binaural_guard.as_mut() {
            guard.reset_history();
        }
        let smooth_seed = if preserve_release_gain {
            self.release_gain.clamp(0.0, 1.0)
        } else {
            self.release_gain = 1.0;
            self.envelope = 1.0;
            1.0
        };
        let smooth_len = derived.smooth_len;
        self.smooth_buf[..smooth_len].fill(smooth_seed);
        self.smooth_pos = 0;
        self.smooth_sum = smooth_seed * smooth_len as f64;
        self.envelope = if smooth_len == 0 {
            self.release_gain.clamp(0.0, 1.0)
        } else {
            smooth_seed
        };

        if !derived.limiter_active || derived.lookahead == 0 {
            return;
        }
        let channels = self.channels();
        if self.pending.is_empty() || self.peaks.is_empty() {
            return;
        }
        let pending_len = self.pending.len() / channels;
        if pending_len == 0 {
            return;
        }
        let valid_frames = if holding_full_bypass {
            self.serial_pending_valid_frames
        } else {
            self.pending_valid_frames
        };
        let max_avail = (valid_frames.min(self.frame) as usize).min(pending_len);
        if max_avail == 0 {
            return;
        }
        let guard = self.binaural_guard.is_some() && derived.lookahead >= BINAURAL_MIN_LOOKAHEAD;
        let tp_warm = if guard {
            BINAURAL_TAPS
        } else if derived.use_true_peak {
            TRUE_PEAK_TAPS_PER_PHASE
        } else {
            0
        };
        let replay_frames =
            max_avail.min(derived.peak_window as usize + smooth_len.max(1) + tp_warm);
        let start_frame = self.frame - replay_frames as u64;
        let warm_end = start_frame + tp_warm.min(replay_frames.saturating_sub(1)) as u64;
        for f in start_frame..self.frame {
            let read = (f % pending_len as u64) as usize * channels;
            let peak = if derived.use_true_peak {
                true_peak_4x_frame(
                    &mut self.tp_history,
                    &mut self.tp_write_pos,
                    &mut self.tp_silent_frames,
                    &mut self.tp_wide_frames,
                    &self.pending[read..read + channels],
                )
            } else {
                self.pending[read..read + channels]
                    .iter()
                    .map(|&x| (x as f64).abs())
                    .fold(0.0_f64, f64::max)
            };
            let peak = if let Some(g) = self.binaural_guard.as_mut().filter(|_| guard) {
                peak.max(g.push(&self.pending[read..read + channels], smooth_len, ceiling))
            } else {
                peak
            };
            if f < warm_end && !guard {
                continue;
            }
            let oldest = f.saturating_sub(derived.peak_window as u64);
            while self.peak_count > 0 && self.peaks[self.peak_head].index < oldest {
                self.peak_head = (self.peak_head + 1) % self.peaks.len();
                self.peak_count -= 1;
            }
            while self.peak_count > 0 {
                let back = (self.peak_head + self.peak_count - 1) % self.peaks.len();
                if self.peaks[back].value > peak {
                    break;
                }
                self.peak_count -= 1;
            }
            let next = (self.peak_head + self.peak_count) % self.peaks.len();
            self.peaks[next] = Peak {
                index: f,
                value: peak,
            };
            self.peak_count += 1;
            let maximum = self.peaks[self.peak_head].value;
            let target = if maximum > ceiling {
                ceiling / maximum
            } else {
                1.0
            };
            self.release_gain =
                target.min(derived.release * self.release_gain + (1.0 - derived.release));
            if smooth_len > 0 {
                let old = self.smooth_buf[self.smooth_pos];
                self.smooth_buf[self.smooth_pos] = self.release_gain;
                self.smooth_pos += 1;
                if self.smooth_pos == smooth_len {
                    self.smooth_pos = 0;
                    self.smooth_sum = self.smooth_buf[..smooth_len].iter().sum();
                } else {
                    self.smooth_sum += self.release_gain - old;
                }
                self.envelope = (self.smooth_sum / smooth_len as f64).clamp(0.0, 1.0);
            } else {
                self.envelope = self.release_gain;
            }
        }
    }

    fn apply_live_config(&mut self, next: &mut Config) {
        let channels = self.channels();
        let delay_cap = if self.delay.is_empty() {
            0
        } else {
            (self.delay.len() / channels).saturating_sub(1) as u32
        };
        let lookahead_cap = if self.pending.is_empty() {
            0
        } else {
            (self.pending.len() / channels).saturating_sub(1) as u32
        };
        for delay in next.delay_frames.iter_mut().take(channels) {
            *delay = (*delay).min(delay_cap);
        }
        next.lookahead_frames = next.lookahead_frames.min(lookahead_cap);
        if self.binaural_guard.is_some()
            && next.limiter != 0
            && next.bypass == 0
            && next.lookahead_frames > 0
        {
            next.lookahead_frames = next.lookahead_frames.max(BINAURAL_MIN_LOOKAHEAD);
        }

        let was_bypassed = self.config.bypass != 0;
        let now_bypassed = next.bypass != 0;
        let was_limiter_active = self.config.limiter != 0 && !was_bypassed;
        let holding_full_bypass = self.bypass_mix == 1.0;
        let wet_limiter_was_running = self.config.limiter != 0 && !holding_full_bypass;
        let derived = DerivedOutputParams::from_config(
            next,
            Some(LiveBufferLimits {
                tp_history_len: self.tp_history.len(),
                peaks_len: self.peaks.len(),
                smooth_buf_len: self.smooth_buf.len(),
            }),
            self.binaural_guard.is_some(),
        );
        if was_bypassed != now_bypassed {
            self.target_bypass_mix = if now_bypassed { 1.0 } else { 0.0 };
        }
        if now_bypassed {
            self.test_gen.stop();
        }

        if next.master != self.current_master {
            self.master_step = ((next.master - self.current_master).abs() / GAIN_RAMP_FRAMES)
                .max(1.0 / GAIN_RAMP_FRAMES);
        }
        for ch in 0..channels {
            let target_trim = next.effective_trim(ch);
            if target_trim != self.current_trim[ch] {
                self.trim_step[ch] = ((target_trim - self.current_trim[ch]).abs()
                    / GAIN_RAMP_FRAMES)
                    .max(1.0 / GAIN_RAMP_FRAMES);
            }
        }

        let mut delay_changed = false;
        for ch in 0..channels {
            if next.delay_frames[ch] != self.config.delay_frames[ch] {
                delay_changed = true;
                break;
            }
        }
        if !now_bypassed {
            self.reprime_pending_on_dry = false;
        }
        if delay_changed {
            if holding_full_bypass {
                // Already fully dry: flush serial bypass-exit readiness so pending only counts
                // samples from the new delay tap; bypass_mix handles dry-to-wet crossfade once primed.
                self.serial_pending_valid_frames = 0;
                self.prev_delay_frames = next.delay_frames;
                self.delay_xfade_left = 0;
                self.reprime_pending_on_dry = false;
            } else {
                // Wet path is still audible (including during bypass entry): preserve valid
                // delay/pending history and crossfade from the previous valid tap.
                let current_max_delay = if self.max_delay > 0 {
                    self.max_delay
                } else {
                    self.config.delay_frames[..channels]
                        .iter()
                        .copied()
                        .max()
                        .unwrap_or(0)
                };
                let still_deferring_delay = self.delay_xfade_left == XFADE_FRAMES
                    && self.delay_valid_frames < current_max_delay as u64;
                if !still_deferring_delay {
                    self.prev_delay_frames = self.config.delay_frames;
                }
                self.delay_xfade_left = XFADE_FRAMES;
                if now_bypassed {
                    self.reprime_pending_on_dry = true;
                }
            }
        } else if !now_bypassed && holding_full_bypass {
            self.prev_delay_frames = next.delay_frames;
            self.delay_xfade_left = 0;
        }

        if derived.lookahead != self.lookahead
            || next.limiter != self.config.limiter
            || derived.limiter_active != was_limiter_active
            || derived.use_true_peak != self.use_true_peak
            || derived.peak_window != self.peak_window
            || derived.smooth_len != self.smooth_len
        {
            let mut preserve_release_gain = wet_limiter_was_running && next.limiter != 0;
            if !now_bypassed && holding_full_bypass {
                // Exiting full bypass: bypass_mix holds dry until delay and pending are primed,
                // then crossfades directly to the primed wet tap without a redundant lookahead xfade.
                self.prev_lookahead = derived.lookahead;
                self.prev_limiter_active = derived.limiter_active;
                self.prev_limiter_envelope = 1.0;
                self.prev_limiter_ceiling = next.ceiling;
                self.lookahead_xfade_left = 0;
            } else {
                let next_wet_limiter_active = next.limiter != 0;
                let still_deferring_la = self.lookahead_xfade_left == XFADE_FRAMES
                    && self.pending_valid_frames < self.lookahead as u64;
                let reversing_la_xfade = self.lookahead_xfade_left > 0
                    && derived.lookahead == self.prev_lookahead
                    && next_wet_limiter_active == self.prev_limiter_active;
                if reversing_la_xfade {
                    if self.prev_limiter_active && !wet_limiter_was_running && next.limiter != 0 {
                        self.release_gain = self.prev_limiter_envelope.clamp(0.0, 1.0);
                        preserve_release_gain = true;
                    }
                    self.lookahead_xfade_left = XFADE_FRAMES - self.lookahead_xfade_left;
                    if self.lookahead_xfade_left == 0 {
                        self.prev_lookahead = derived.lookahead;
                        self.prev_limiter_active = next_wet_limiter_active;
                        self.prev_limiter_envelope = 1.0;
                        self.prev_limiter_ceiling = next.ceiling;
                    } else {
                        self.prev_lookahead = self.lookahead;
                        self.prev_limiter_active = wet_limiter_was_running;
                        if wet_limiter_was_running {
                            self.prev_limiter_envelope = self.envelope.clamp(0.0, 1.0);
                            self.prev_limiter_ceiling = self.config.ceiling;
                        } else {
                            self.prev_limiter_envelope = 1.0;
                            self.prev_limiter_ceiling = next.ceiling;
                        }
                    }
                } else {
                    if !still_deferring_la {
                        self.prev_lookahead = self.lookahead;
                        self.prev_limiter_active = wet_limiter_was_running;
                        if wet_limiter_was_running {
                            self.prev_limiter_envelope = self.envelope.clamp(0.0, 1.0);
                            self.prev_limiter_ceiling = self.config.ceiling;
                        } else {
                            self.prev_limiter_envelope = 1.0;
                            self.prev_limiter_ceiling = next.ceiling;
                        }
                    } else if self.prev_limiter_active && wet_limiter_was_running {
                        self.prev_limiter_envelope = self.envelope.clamp(0.0, 1.0);
                        self.prev_limiter_ceiling = self.config.ceiling;
                    }
                    self.lookahead_xfade_left = XFADE_FRAMES;
                }
            }
            if let Some(guard) = self.binaural_guard.as_mut() {
                if self.lookahead_xfade_left == 0
                    || !self.prev_limiter_active
                    || self.prev_lookahead < BINAURAL_MIN_LOOKAHEAD
                    || derived.lookahead < BINAURAL_MIN_LOOKAHEAD
                {
                    guard.fade_len = 0;
                } else if self.prev_lookahead == self.lookahead {
                    // O(1) transfer, with both buffers allocated before playback.
                    // A deferred increase can keep an earlier outgoing tap.
                    std::mem::swap(&mut guard.fade_buf, &mut self.smooth_buf);
                    guard.fade_len = self.smooth_len;
                    guard.fade_pos = self.smooth_pos;
                    guard.fade_sum = self.smooth_sum;
                    guard.fade_gain = self.release_gain;
                }
            }
            self.prime_limiter_state_from_pending(
                derived,
                next.ceiling,
                holding_full_bypass,
                preserve_release_gain,
            );
        } else if self.binaural_guard.is_some()
            && derived.lookahead >= BINAURAL_MIN_LOOKAHEAD
            && next.ceiling != self.config.ceiling
        {
            self.prime_limiter_state_from_pending(derived, next.ceiling, holding_full_bypass, true);
        }

        if !self.config.eq_config_equal(next) {
            self.eq.update(next, !holding_full_bypass);
        }

        self.max_delay = derived.max_delay;
        self.lookahead = derived.lookahead;
        self.use_true_peak = derived.use_true_peak;
        self.peak_window = derived.peak_window;
        self.smooth_len = derived.smooth_len;
        self.release = derived.release;
        if let Some(m) = self.meter.as_ref() {
            m.update_config(
                next.master,
                next.ceiling,
                self.lookahead,
                self.use_true_peak,
            );
        }
    }

    pub fn enable_live_control(&mut self, master_is_ceiling: bool) {
        self.master_is_ceiling = master_is_ceiling;
        if self.config.limiter == 0 || self.config.bypass != 0 {
            return;
        }
        let enabled = std::env::var_os("LOCALAPPDATA").is_some_and(|p| {
            std::path::PathBuf::from(p)
                .join("Merula/dsp-ab/enabled")
                .is_file()
        });
        if enabled || master_is_ceiling {
            self.meter = Some(crate::limiter_control::register(
                self.config.master,
                self.config.ceiling,
                self.lookahead,
            ));
        }
    }
    pub fn channels(&self) -> usize {
        self.config.channels as usize
    }
    pub fn process(&mut self, samples: &mut [f32]) -> Result<(), String> {
        if self.finishing {
            return Err("Input finished".into());
        }
        self.poll_live_config();
        self.poll_live_hptf();
        self.poll_test_signal();
        let channels = self.channels();
        if !samples.len().is_multiple_of(channels) {
            return Err("Invalid output block".into());
        }
        let frames = samples.len() / channels;
        if self.frame.checked_add(frames as u64).is_none() {
            return Err("Frame overflow".into());
        }
        let test_signal_running = self.test_gen.is_active_or_ramping();
        let settled = self.is_settled() && !test_signal_running;
        if self.config.bypass != 0 && self.bypass_mix == 1.0 && !test_signal_running {
            self.clear_convolution_for_full_bypass();
            if self.live.is_some() && frames > 0 {
                let BlockRingSetup {
                    target_boost,
                    use_delay_ring,
                    delay_len,
                    mut delay_write,
                    use_pending_ring,
                    pending_len,
                    mut pending_write,
                } = self.prepare_block_rings(channels);
                let bypass_max_delay = self.config.delay_frames[..channels]
                    .iter()
                    .copied()
                    .max()
                    .unwrap_or(0);
                for frame in samples.chunks_exact(channels) {
                    self.ramp_frame_gains(target_boost);
                    let boost = self.boost_linear;
                    let eq_active = self.eq.needs_processing();
                    let mut aligned = [0f32; 32];
                    let delay_ready;
                    self.process_bypass_warmup_frame(
                        frame,
                        &mut aligned[..channels],
                        boost,
                        eq_active,
                    );
                    if use_delay_ring {
                        let base = delay_write * channels;
                        delay_ready = self.delay_valid_frames >= bypass_max_delay as u64;
                        self.delay[base..base + channels].copy_from_slice(&aligned[..channels]);
                        for (ch, slot) in aligned.iter_mut().enumerate().take(channels) {
                            let delay = self.config.delay_frames[ch] as usize;
                            if delay as u64 <= self.delay_valid_frames {
                                let read = Self::ring_sub(delay_write, delay, delay_len);
                                *slot = self.delay[read * channels + ch];
                            } else {
                                *slot = 0.0;
                            }
                        }
                        self.delay_valid_frames = self.delay_valid_frames.saturating_add(1);
                        Self::advance_ring_cursor(&mut delay_write, delay_len);
                    } else {
                        delay_ready = true;
                    }
                    self.eq.finish_frame();
                    if use_pending_ring {
                        let base = pending_write * channels;
                        self.pending[base..base + channels].copy_from_slice(&aligned[..channels]);
                        self.pending_valid_frames = self.pending_valid_frames.saturating_add(1);
                        if delay_ready {
                            self.serial_pending_valid_frames =
                                self.serial_pending_valid_frames.saturating_add(1);
                        } else {
                            self.serial_pending_valid_frames = 0;
                        }
                        Self::advance_ring_cursor(&mut pending_write, pending_len);
                    }
                }
            }
            self.frame += frames as u64;
            self.has_input |= frames > 0;
            return Ok(());
        }
        if self.config.neutral()
            && settled
            && self.live.is_none()
            && !self.has_active_convolution()
            && !self.has_active_hptf()
        {
            if samples.iter().any(|s| !s.is_finite()) {
                return Err("Invalid output sample".into());
            }
            self.frame += frames as u64;
            self.has_input |= frames > 0;
            return Ok(());
        }
        let max_master = self.current_master.max(self.config.master);
        let mut max_gain = [0.0_f64; 32];
        for (ch, slot) in max_gain.iter_mut().enumerate().take(channels) {
            *slot = max_master
                * self.current_trim[ch]
                    .abs()
                    .max(self.config.effective_trim(ch).abs());
        }
        let max_gain = &max_gain[..channels];
        for frame in samples.chunks_exact(channels) {
            for (ch, &s) in frame.iter().enumerate() {
                let value = (s as f64) * max_gain[ch];
                if !s.is_finite() || !value.is_finite() || value.abs() > f32::MAX as f64 {
                    return Err("Invalid output sample".into());
                }
            }
        }
        self.has_input |= frames > 0;
        self.process_unchecked(samples);
        Ok(())
    }
    pub(crate) fn report_adapter_gain(&self, gains_db: [f64; 2]) {
        if let Some(meter) = &self.meter {
            for (field, gain) in meter.loudness_gain.iter().zip(gains_db) {
                field.store(gain.to_bits(), std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    #[inline(always)]
    fn clamp_sample_f64_to_f32(value: f64) -> f32 {
        if value.is_finite() {
            value.clamp(-(f32::MAX as f64), f32::MAX as f64) as f32
        } else {
            0.0
        }
    }
    #[inline(always)]
    fn zero_overflow_sample_f64_to_f32(value: f64) -> f32 {
        if value.is_finite() && value.abs() <= f32::MAX as f64 {
            value as f32
        } else {
            0.0
        }
    }
    #[inline(always)]
    fn ring_sub(write: usize, offset: usize, len: usize) -> usize {
        if write >= offset {
            write - offset
        } else {
            write + len - offset
        }
    }
    #[inline(always)]
    fn advance_ring_cursor(cursor: &mut usize, len: usize) {
        *cursor += 1;
        if *cursor == len {
            *cursor = 0;
        }
    }
    #[inline]
    fn prepare_block_rings(&self, channels: usize) -> BlockRingSetup {
        let requested = if self.meter.is_some() {
            crate::limiter_control::gain()
        } else {
            0.
        };
        let target_boost = if self.master_is_ceiling {
            requested.min(0.)
        } else {
            requested
        };
        let use_delay_ring = !self.delay.is_empty();
        let delay_len = if use_delay_ring {
            self.delay.len() / channels
        } else {
            1
        };
        let delay_write = if use_delay_ring {
            (self.frame % delay_len as u64) as usize
        } else {
            0
        };
        let use_pending_ring = !self.pending.is_empty();
        let pending_len = if use_pending_ring {
            self.pending.len() / channels
        } else {
            1
        };
        let pending_write = if use_pending_ring {
            (self.frame % pending_len as u64) as usize
        } else {
            0
        };
        BlockRingSetup {
            target_boost,
            use_delay_ring,
            delay_len,
            delay_write,
            use_pending_ring,
            pending_len,
            pending_write,
        }
    }
    #[inline(always)]
    fn write_lookahead_crossfade(
        &self,
        output: &mut [f32],
        new_samples: &[f32],
        aligned: &[f32],
        params: LookaheadCrossfadeParams,
    ) {
        let channels = output.len();
        let old_tap = {
            let slice = if self.prev_lookahead == 0 {
                Some(&aligned[..channels])
            } else if params.check_pending_ring
                && self.pending_valid_frames >= self.prev_lookahead as u64
            {
                let old_read = Self::ring_sub(
                    params.pending_write,
                    self.prev_lookahead as usize,
                    params.pending_len,
                ) * channels;
                Some(&self.pending[old_read..old_read + channels])
            } else {
                None
            };
            slice.map(|s| {
                let old_env = if self.prev_limiter_active {
                    let old_peak = s.iter().map(|x| (*x as f64).abs()).fold(0f64, f64::max);
                    params
                        .envelope_ref
                        .min(params.ceiling / old_peak.max(params.ceiling))
                } else {
                    1.0
                };
                (s, old_env)
            })
        };
        for ch in 0..channels {
            let new_s = new_samples[ch] as f64 * params.new_env;
            let old_s = match old_tap {
                Some((slice, old_env)) => slice[ch] as f64 * old_env,
                None => 0.0,
            };
            output[ch] = (old_s * (1.0 - params.la_t) + new_s * params.la_t) as f32;
        }
    }
    #[inline(always)]
    fn ramp_frame_gains(&mut self, target_boost: f64) {
        if self.boost_db != target_boost {
            self.boost_db += (target_boost - self.boost_db).clamp(-12. / 2400., 12. / 2400.);
            self.boost_linear = 10f64.powf(self.boost_db / 20.);
        }
        if self.current_master != self.config.master {
            let delta = self.config.master - self.current_master;
            if delta.abs() <= self.master_step {
                self.current_master = self.config.master;
            } else {
                self.current_master += delta.clamp(-self.master_step, self.master_step);
            }
        }
    }
    #[inline(always)]
    fn ramp_channel_trim(&mut self, ch: usize, target_trim: f64) -> f64 {
        if self.current_trim[ch] != target_trim {
            let delta = target_trim - self.current_trim[ch];
            if delta.abs() <= self.trim_step[ch] {
                self.current_trim[ch] = target_trim;
            } else {
                self.current_trim[ch] += delta.clamp(-self.trim_step[ch], self.trim_step[ch]);
            }
        }
        self.current_trim[ch]
    }
    #[inline(always)]
    fn gains_are_settled(&self, channels: usize, target_boost: f64, target_trim: &[f64]) -> bool {
        self.boost_db == target_boost
            && self.current_master == self.config.master
            && self.current_trim[..channels] == target_trim[..channels]
    }
    #[inline(always)]
    fn settled_channel_gains(&self, channels: usize) -> [f64; 32] {
        let mut ch_gain = [0.0_f64; 32];
        for (slot, &trim) in ch_gain[..channels]
            .iter_mut()
            .zip(&self.current_trim[..channels])
        {
            *slot = self.current_master * trim * self.boost_linear;
        }
        ch_gain
    }
    #[inline(always)]
    fn process_bypass_warmup_frame(
        &mut self,
        frame: &[f32],
        dst: &mut [f32],
        boost: f64,
        eq_active: bool,
    ) {
        for (ch, (&s, slot)) in frame.iter().zip(dst.iter_mut()).enumerate() {
            let target_trim = self.config.effective_trim(ch);
            let trim = self.ramp_channel_trim(ch, target_trim);
            let dry_s = if s.is_finite() { s } else { 0.0 };
            let gain = self.current_master * trim * boost;
            *slot = if gain == 1. && !eq_active {
                dry_s
            } else {
                let scaled = dry_s as f64 * gain;
                let eq_out = if eq_active {
                    self.eq.process_sample(ch, scaled)
                } else {
                    scaled
                };
                Self::zero_overflow_sample_f64_to_f32(eq_out)
            };
        }
    }
    #[inline(always)]
    fn process_pre_delay_frame(
        &mut self,
        input: &[f32],
        dst: &mut [f32],
        target_trim: &[f64],
        state: PreDelayFrameState,
    ) {
        let channels = dst.len();
        if state.steady_conv {
            for (ch, slot) in dst.iter_mut().enumerate() {
                *slot = self.conv_tile[ch * state.tile_frames + state.f_idx];
            }
            return;
        }
        if state.steady_eq {
            let eq_frame = &self.eq_tile[state.f_idx * channels..(state.f_idx + 1) * channels];
            for (&eq_out, slot) in eq_frame.iter().zip(dst.iter_mut()) {
                *slot = Self::clamp_sample_f64_to_f32(eq_out);
            }
        } else {
            for (ch, (&sample, slot)) in input.iter().zip(dst.iter_mut()).enumerate() {
                let trim = self.ramp_channel_trim(ch, target_trim[ch]);
                let gain = self.current_master * trim * state.boost;
                *slot = if gain == 1. && !state.eq_active {
                    sample
                } else {
                    let gained = sample as f64 * gain;
                    let eq_out = if state.eq_active {
                        self.eq.process_sample(ch, gained)
                    } else {
                        gained
                    };
                    Self::clamp_sample_f64_to_f32(eq_out)
                };
            }
        }
        if state.conv_active {
            let conv = self.conv.as_mut().unwrap();
            for (ch, slot) in dst.iter_mut().enumerate() {
                let value = *slot;
                let wet_new = conv.process_sample(ch, value);
                let wet_new = if wet_new.is_finite() { wet_new } else { 0.0 };
                let wet = if state.conv_swap_active {
                    let wet_old = self.conv_prev.as_mut().unwrap().process_sample(ch, value);
                    let wet_old = if wet_old.is_finite() { wet_old } else { 0.0 };
                    ((wet_old as f64) * (1.0 - state.conv_xfade_t)
                        + (wet_new as f64) * state.conv_xfade_t) as f32
                } else {
                    wet_new
                };
                *slot = if self.conv_mix == 1.0 {
                    wet
                } else {
                    ((value as f64) * (1.0 - self.conv_mix) + (wet as f64) * self.conv_mix) as f32
                };
            }
        }
    }

    fn settle_hptf_inaudible(&mut self) {
        self.hptf_xfade_left = 0;
        if let Some(live) = self.hptf_live.as_ref() {
            if let Some(prev) = self.hptf_prev.take() {
                live.retire(prev);
            }
        } else if let Some(prev) = self.hptf_prev.as_mut() {
            prev.reset();
        }
        if self.hptf_dirty {
            if let Some(bank) = self.hptf_conv.as_mut() {
                bank.reset();
            }
            if let Some(prev) = self.hptf_prev.as_mut() {
                prev.reset();
            }
            self.hptf_dirty = false;
        }
    }

    #[inline(always)]
    fn process_hptf_frame(&mut self, frame: &mut [f32], position: usize, block_frames: usize) {
        if frame.len() < 2 {
            return;
        }
        if self.hptf_mix <= 0.0 && self.target_hptf_mix <= 0.0 {
            self.settle_hptf_inaudible();
            if self.hptf_pending_retire
                && let Some(live) = self.hptf_live.as_ref()
            {
                if let Some(old) = self.hptf_conv.take() {
                    live.retire(old);
                }
                if let Some(old) = self.hptf_prev.take() {
                    live.retire(old);
                }
                self.hptf_pending_retire = false;
                self.hptf_dirty = false;
            }
            return;
        }
        let t = (position + 1) as f32 / block_frames.max(1) as f32;
        let gate = self.hptf_gate[0] + (self.hptf_gate[1] - self.hptf_gate[0]) * t;
        let mix = (self.hptf_mix as f32 * gate).clamp(0.0, 1.0);
        if mix == 0.0 {
            self.settle_hptf_inaudible();
            // A gate-driven bypass must clear convolution history before the
            // gate opens again, otherwise stale pre-bypass FDL state can be
            // replayed at the first active sample.
            self.hptf_dirty = false;
            if self.hptf_mix == 0.0 && self.target_hptf_mix == 0.0 && self.hptf_pending_retire {
                if let Some(live) = self.hptf_live.as_ref() {
                    if let Some(old) = self.hptf_conv.take() {
                        live.retire(old);
                    }
                    if let Some(old) = self.hptf_prev.take() {
                        live.retire(old);
                    }
                } else {
                    if let Some(old) = self.hptf_conv.as_mut() {
                        old.reset();
                    }
                    if let Some(old) = self.hptf_prev.as_mut() {
                        old.reset();
                    }
                }
                self.hptf_pending_retire = false;
            }
            return;
        }
        let dry_l = frame[0];
        let dry_r = frame[1];
        let (wet_l, wet_r) = {
            let Some(bank) = self.hptf_conv.as_mut() else {
                return;
            };
            (bank.process_sample(0, dry_l), bank.process_sample(1, dry_r))
        };
        self.hptf_dirty = true;
        let wet_l = if wet_l.is_finite() { wet_l } else { 0.0 };
        let wet_r = if wet_r.is_finite() { wet_r } else { 0.0 };
        let (wet_l, wet_r) = if self.hptf_xfade_left > 0
            && let Some(prev) = self.hptf_prev.as_mut()
        {
            let old_l = prev.process_sample(0, dry_l);
            let old_r = prev.process_sample(1, dry_r);
            let old_l = if old_l.is_finite() { old_l } else { 0.0 };
            let old_r = if old_r.is_finite() { old_r } else { 0.0 };
            let t = ((XFADE_FRAMES.saturating_sub(self.hptf_xfade_left) + 1) as f32
                / XFADE_FRAMES as f32)
                .min(1.0);
            (
                old_l.mul_add(1.0 - t, wet_l * t),
                old_r.mul_add(1.0 - t, wet_r * t),
            )
        } else {
            (wet_l, wet_r)
        };
        frame[0] = dry_l.mul_add(1.0 - mix, wet_l * mix);
        frame[1] = dry_r.mul_add(1.0 - mix, wet_r * mix);
        if self.hptf_xfade_left > 0 {
            self.hptf_xfade_left -= 1;
            if self.hptf_xfade_left == 0
                && let Some(mut prev) = self.hptf_prev.take()
            {
                if let Some(live) = self.hptf_live.as_ref() {
                    live.retire(prev);
                } else {
                    prev.reset();
                    self.hptf_prev = Some(prev);
                }
            }
        }
        if self.hptf_mix == 0.0 && self.target_hptf_mix == 0.0 && self.hptf_pending_retire {
            if let Some(live) = self.hptf_live.as_ref() {
                if let Some(old) = self.hptf_conv.take() {
                    live.retire(old);
                }
                if let Some(old) = self.hptf_prev.take() {
                    live.retire(old);
                }
            }
            self.hptf_pending_retire = false;
            self.hptf_dirty = false;
        }
    }
    fn process_unchecked(&mut self, samples: &mut [f32]) {
        let channels = self.channels();
        let BlockRingSetup {
            target_boost,
            use_delay_ring,
            delay_len,
            mut delay_write,
            use_pending_ring,
            pending_len,
            mut pending_write,
        } = self.prepare_block_rings(channels);
        let active_max_delay = if self.max_delay > 0 {
            self.max_delay
        } else {
            self.config.delay_frames[..channels]
                .iter()
                .copied()
                .max()
                .unwrap_or(0)
        };
        let need_scalar_peak = (self.config.limiter != 0 && !self.use_true_peak)
            || (self.config.limiter == 0 && self.meter.is_some());
        let peaks_len = self.peaks.len();
        let bypass_step = 1.0 / XFADE_FRAMES as f64;
        let conv_step = 1.0 / XFADE_FRAMES as f64;
        let hptf_step = 1.0 / XFADE_FRAMES as f64;
        let mut target_trim = [0.0_f64; 32];
        for (ch, slot) in target_trim.iter_mut().enumerate().take(channels) {
            *slot = self.config.effective_trim(ch);
        }
        let mut tile_boost_db = [0.0_f64; EQ_TILE_FRAMES];

        let block_frames = samples.len() / channels;
        for (tile_index, tile) in samples.chunks_mut(EQ_TILE_FRAMES * channels).enumerate() {
            let tile_frames = tile.len() / channels;
            let block_offset = tile_index * EQ_TILE_FRAMES;
            let tile_has_test = self.test_gen.is_active_or_ramping();
            let tile_needs_dry = self.bypass_mix != self.target_bypass_mix || self.bypass_mix > 0.0;
            if tile_has_test {
                let dry_out = if tile_needs_dry {
                    Some(&mut self.dry_tile[..tile.len()])
                } else {
                    None
                };
                self.test_gen.apply_to_buffer(tile, dry_out, channels);
            }
            let steady_eq = self.eq.is_steady_active();
            if steady_eq {
                if self.gains_are_settled(channels, target_boost, &target_trim) {
                    let ch_gain = self.settled_channel_gains(channels);
                    let ch_gain = &ch_gain[..channels];
                    let eq_buf = &mut self.eq_tile[..tile_frames * channels];
                    for (src, dst) in tile
                        .chunks_exact(channels)
                        .zip(eq_buf.chunks_exact_mut(channels))
                    {
                        for ch in 0..channels {
                            dst[ch] = src[ch] as f64 * ch_gain[ch];
                        }
                    }
                    tile_boost_db[..tile_frames].fill(self.boost_db);
                } else {
                    for (f_idx, src) in tile.chunks_exact(channels).enumerate() {
                        self.ramp_frame_gains(target_boost);
                        tile_boost_db[f_idx] = self.boost_db;
                        let boost = self.boost_linear;
                        let dst_base = f_idx * channels;
                        for (ch, &sample) in src.iter().enumerate() {
                            let trim = self.ramp_channel_trim(ch, target_trim[ch]);
                            let gain = self.current_master * trim * boost;
                            self.eq_tile[dst_base + ch] = sample as f64 * gain;
                        }
                    }
                }
                self.eq
                    .process_steady_block(&mut self.eq_tile[..tile_frames * channels], tile_frames);
            }
            let eq_bypassed_settled =
                !steady_eq && !self.eq.needs_processing() && self.eq.is_settled();
            let steady_conv = self.config.bypass == 0
                && self.conv.is_some()
                && self.conv_mix == 1.0
                && self.target_conv_mix == 1.0
                && self.conv_xfade_left == 0
                && (steady_eq || eq_bypassed_settled);
            if steady_conv {
                if steady_eq {
                    let eq_buf = &self.eq_tile[..tile_frames * channels];
                    let conv_buf = &mut self.conv_tile[..tile_frames * channels];
                    for (f_idx, eq_frame) in eq_buf.chunks_exact(channels).enumerate() {
                        for ch in 0..channels {
                            conv_buf[ch * tile_frames + f_idx] =
                                Self::clamp_sample_f64_to_f32(eq_frame[ch]);
                        }
                    }
                } else if self.gains_are_settled(channels, target_boost, &target_trim) {
                    let ch_gain = self.settled_channel_gains(channels);
                    let conv_buf = &mut self.conv_tile[..tile_frames * channels];
                    for (f_idx, src) in tile.chunks_exact(channels).enumerate() {
                        for ch in 0..channels {
                            let gain = ch_gain[ch];
                            let value = if gain == 1.0 {
                                src[ch]
                            } else {
                                Self::clamp_sample_f64_to_f32(src[ch] as f64 * gain)
                            };
                            conv_buf[ch * tile_frames + f_idx] = value;
                        }
                    }
                    tile_boost_db[..tile_frames].fill(self.boost_db);
                } else {
                    for (f_idx, src) in tile.chunks_exact(channels).enumerate() {
                        self.ramp_frame_gains(target_boost);
                        tile_boost_db[f_idx] = self.boost_db;
                        let boost = self.boost_linear;
                        for (ch, &sample) in src.iter().enumerate() {
                            let trim = self.ramp_channel_trim(ch, target_trim[ch]);
                            let gain = self.current_master * trim * boost;
                            let value = if gain == 1.0 {
                                sample
                            } else {
                                Self::clamp_sample_f64_to_f32(sample as f64 * gain)
                            };
                            self.conv_tile[ch * tile_frames + f_idx] = value;
                        }
                    }
                }
                let conv_buf = &mut self.conv_tile[..tile_frames * channels];
                let conv = self.conv.as_mut().unwrap();
                for ch in 0..channels {
                    let ch_slice = &mut conv_buf[ch * tile_frames..(ch + 1) * tile_frames];
                    conv.process_channel_block(ch, ch_slice);
                    for s in ch_slice.iter_mut() {
                        if !s.is_finite() {
                            *s = 0.0;
                        }
                    }
                }
                self.conv_dirty = true;
            }
            let conv_inactive_settled = self.conv.is_none()
                || (self.conv_mix == 0.0
                    && self.target_conv_mix == 0.0
                    && !self.conv_dirty
                    && !self.conv_pending_retire);
            let pre_hptf_tile_ready = steady_conv
                || (conv_inactive_settled
                    && (steady_eq
                        || (eq_bypassed_settled
                            && self.gains_are_settled(channels, target_boost, &target_trim))));
            let steady_hptf = channels >= 2
                && self.config.bypass == 0
                && self.hptf_conv.is_some()
                && self.hptf_mix == 1.0
                && self.target_hptf_mix == 1.0
                && self.hptf_xfade_left == 0
                && !self.hptf_pending_retire
                && self.hptf_gate == [1.0, 1.0]
                && pre_hptf_tile_ready;
            if steady_hptf {
                if !steady_conv {
                    if steady_eq {
                        let eq_buf = &self.eq_tile[..tile_frames * channels];
                        let conv_buf = &mut self.conv_tile[..2 * tile_frames];
                        for (f_idx, eq_frame) in eq_buf.chunks_exact(channels).enumerate() {
                            conv_buf[f_idx] = Self::clamp_sample_f64_to_f32(eq_frame[0]);
                            conv_buf[tile_frames + f_idx] =
                                Self::clamp_sample_f64_to_f32(eq_frame[1]);
                        }
                    } else {
                        let ch_gain = self.settled_channel_gains(channels);
                        let gain_l = ch_gain[0];
                        let gain_r = ch_gain[1];
                        let conv_buf = &mut self.conv_tile[..2 * tile_frames];
                        for (f_idx, src) in tile.chunks_exact(channels).enumerate() {
                            conv_buf[f_idx] = if gain_l == 1.0 {
                                src[0]
                            } else {
                                Self::clamp_sample_f64_to_f32(src[0] as f64 * gain_l)
                            };
                            conv_buf[tile_frames + f_idx] = if gain_r == 1.0 {
                                src[1]
                            } else {
                                Self::clamp_sample_f64_to_f32(src[1] as f64 * gain_r)
                            };
                        }
                    }
                }
                let conv_buf = &mut self.conv_tile[..2 * tile_frames];
                let hptf = self.hptf_conv.as_mut().unwrap();
                for ch in 0..2 {
                    let ch_slice = &mut conv_buf[ch * tile_frames..(ch + 1) * tile_frames];
                    hptf.process_channel_block(ch, ch_slice);
                    for s in ch_slice.iter_mut() {
                        if !s.is_finite() {
                            *s = 0.0;
                        }
                    }
                }
                self.hptf_dirty = true;
            }

            for (f_idx, output) in tile.chunks_exact_mut(channels).enumerate() {
                let (conv_active, conv_swap_active, conv_xfade_t) = if steady_conv {
                    (false, false, 1.0)
                } else {
                    let conv_bypass_cleared = self.config.bypass != 0
                        && self.bypass_mix == 1.0
                        && self.target_bypass_mix == 1.0;
                    if conv_bypass_cleared {
                        self.clear_convolution_for_full_bypass();
                    } else if self.conv_mix != self.target_conv_mix {
                        let delta = self.target_conv_mix - self.conv_mix;
                        if delta.abs() <= conv_step {
                            self.conv_mix = self.target_conv_mix;
                        } else {
                            self.conv_mix += delta.clamp(-conv_step, conv_step);
                        }
                    }
                    let conv_active = !conv_bypass_cleared
                        && self.conv.is_some()
                        && (self.conv_mix > 0.0 || self.target_conv_mix > 0.0);
                    let conv_swap_active =
                        conv_active && self.conv_xfade_left > 0 && self.conv_prev.is_some();
                    let conv_xfade_t = if conv_swap_active {
                        (XFADE_FRAMES - self.conv_xfade_left + 1) as f64 / XFADE_FRAMES as f64
                    } else {
                        1.0
                    };
                    if conv_active {
                        self.conv_dirty = true;
                    } else if self.conv_mix == 0.0 && self.target_conv_mix == 0.0 {
                        if self.conv_pending_retire {
                            if let Some(live_conv) = self.live_conv.as_ref() {
                                if let Some(old_bank) = self.conv.take() {
                                    live_conv.retire(old_bank);
                                }
                                if let Some(prev_bank) = self.conv_prev.take() {
                                    live_conv.retire(prev_bank);
                                }
                            } else {
                                self.conv = None;
                                self.conv_prev = None;
                            }
                            self.conv_xfade_left = 0;
                            self.conv_dirty = false;
                            self.conv_pending_retire = false;
                        } else if self.conv_dirty {
                            if let Some(bank) = self.conv.as_mut() {
                                bank.reset();
                            }
                            if let Some(prev_bank) = self.conv_prev.take()
                                && let Some(live_conv) = self.live_conv.as_ref()
                            {
                                live_conv.retire(prev_bank);
                            }
                            self.conv_xfade_left = 0;
                            self.conv_dirty = false;
                        }
                    }
                    (conv_active, conv_swap_active, conv_xfade_t)
                };
                let mut dry = [0f32; 32];
                let crossfading_bypass =
                    self.bypass_mix != self.target_bypass_mix || self.bypass_mix > 0.0;
                if crossfading_bypass {
                    if tile_has_test {
                        dry[..channels].copy_from_slice(
                            &self.dry_tile[f_idx * channels..(f_idx + 1) * channels],
                        );
                    } else {
                        dry[..channels].copy_from_slice(output);
                    }
                }
                let mut eq_active = false;
                let mut boost = 1.0;
                let frame_boost_db = if steady_eq || steady_conv {
                    tile_boost_db[f_idx]
                } else {
                    self.ramp_frame_gains(target_boost);
                    boost = self.boost_linear;
                    eq_active = self.eq.needs_processing();
                    self.boost_db
                };
                let delay_primed = active_max_delay == 0
                    || !use_delay_ring
                    || self.delay_valid_frames >= active_max_delay as u64;
                let serial_pending_primed = self.lookahead == 0
                    || !use_pending_ring
                    || self.serial_pending_valid_frames >= self.lookahead as u64;
                let mut aligned = [0f32; 32];
                let mut aligned_valid = true;
                self.process_pre_delay_frame(
                    output,
                    &mut aligned[..channels],
                    &target_trim,
                    PreDelayFrameState {
                        tile_frames,
                        f_idx,
                        steady_conv,
                        steady_eq,
                        eq_active,
                        conv_active,
                        conv_swap_active,
                        conv_xfade_t,
                        boost,
                    },
                );
                if steady_hptf {
                    if !steady_conv {
                        aligned[0] = self.conv_tile[f_idx];
                        aligned[1] = self.conv_tile[tile_frames + f_idx];
                    }
                } else {
                    if self.hptf_mix != self.target_hptf_mix {
                        let delta = self.target_hptf_mix - self.hptf_mix;
                        self.hptf_mix = if delta.abs() <= hptf_step {
                            self.target_hptf_mix
                        } else {
                            self.hptf_mix + delta.clamp(-hptf_step, hptf_step)
                        };
                        if self.hptf_mix == 0.0
                            && self.target_hptf_mix == 0.0
                            && self.hptf_pending_retire
                        {
                            self.settle_hptf_inaudible();
                            if let Some(live) = self.hptf_live.as_ref()
                                && let Some(old) = self.hptf_conv.take()
                            {
                                live.retire(old);
                            }
                            self.hptf_pending_retire = false;
                            self.hptf_dirty = false;
                        }
                    }
                    self.process_hptf_frame(
                        &mut aligned[..channels],
                        block_offset + f_idx,
                        block_frames,
                    );
                }
                if use_delay_ring {
                    let write_base = delay_write * channels;
                    self.delay[write_base..write_base + channels]
                        .copy_from_slice(&aligned[..channels]);
                    let xfade_active = self.delay_xfade_left > 0;
                    let defer_delay_xfade = xfade_active && !delay_primed;
                    let xfade_t = if xfade_active {
                        (XFADE_FRAMES - self.delay_xfade_left + 1) as f64 / XFADE_FRAMES as f64
                    } else {
                        1.0
                    };
                    for (ch, slot) in aligned.iter_mut().enumerate().take(channels) {
                        let delay = self.config.delay_frames[ch] as usize;
                        let delayed = if defer_delay_xfade {
                            let tap_delay =
                                if self.prev_delay_frames[ch] != self.config.delay_frames[ch] {
                                    self.prev_delay_frames[ch] as usize
                                } else {
                                    delay
                                };
                            if tap_delay as u64 > self.delay_valid_frames {
                                aligned_valid = false;
                                0.0
                            } else {
                                let read = Self::ring_sub(delay_write, tap_delay, delay_len);
                                self.delay[read * channels + ch]
                            }
                        } else {
                            let new_sample = if delay as u64 > self.delay_valid_frames {
                                aligned_valid = false;
                                0.0
                            } else {
                                let read = Self::ring_sub(delay_write, delay, delay_len);
                                self.delay[read * channels + ch]
                            };
                            if xfade_active
                                && self.prev_delay_frames[ch] != self.config.delay_frames[ch]
                            {
                                let old_delay = self.prev_delay_frames[ch] as usize;
                                let old_sample = if old_delay as u64 > self.delay_valid_frames {
                                    aligned_valid = false;
                                    0.0
                                } else {
                                    let read = Self::ring_sub(delay_write, old_delay, delay_len);
                                    self.delay[read * channels + ch]
                                };
                                ((old_sample as f64) * (1.0 - xfade_t)
                                    + (new_sample as f64) * xfade_t)
                                    as f32
                            } else {
                                new_sample
                            }
                        };
                        *slot = delayed;
                    }
                    if xfade_active && !defer_delay_xfade {
                        self.delay_xfade_left -= 1;
                    }
                    self.delay_valid_frames = self.delay_valid_frames.saturating_add(1);
                    Self::advance_ring_cursor(&mut delay_write, delay_len);
                }
                if !steady_eq && !steady_conv {
                    self.eq.finish_frame();
                }
                if conv_swap_active {
                    self.conv_xfade_left -= 1;
                    if self.conv_xfade_left == 0 {
                        if let Some(old_bank) = self.conv_prev.take()
                            && let Some(live_conv) = self.live_conv.as_ref()
                        {
                            live_conv.retire(old_bank);
                        }
                        if !self.finishing {
                            self.poll_live_convolution();
                        }
                    }
                }
                let mut peak = if need_scalar_peak {
                    let mut p = 0.0_f64;
                    for &s in &aligned[..channels] {
                        p = p.max((s as f64).abs());
                    }
                    p
                } else {
                    0.0
                };
                if use_pending_ring
                    && (self.lookahead > 0 || self.lookahead_xfade_left > 0 || self.live.is_some())
                {
                    let write = pending_write * channels;
                    self.pending[write..write + channels].copy_from_slice(&aligned[..channels]);
                }
                let la_xfade_active = self.lookahead_xfade_left > 0;
                let mut defer_la_xfade = false;
                let la_t = if la_xfade_active {
                    (XFADE_FRAMES - self.lookahead_xfade_left + 1) as f64 / XFADE_FRAMES as f64
                } else {
                    1.0
                };
                if self.config.limiter == 0 {
                    if la_xfade_active {
                        self.write_lookahead_crossfade(
                            output,
                            &aligned[..channels],
                            &aligned[..channels],
                            LookaheadCrossfadeParams {
                                new_env: 1.0,
                                pending_write,
                                pending_len,
                                check_pending_ring: use_pending_ring,
                                envelope_ref: self.prev_limiter_envelope,
                                ceiling: self.prev_limiter_ceiling,
                                la_t,
                            },
                        );
                    } else {
                        output.copy_from_slice(&aligned[..channels]);
                    }
                } else {
                    if self.use_true_peak {
                        peak = true_peak_4x_frame(
                            &mut self.tp_history,
                            &mut self.tp_write_pos,
                            &mut self.tp_silent_frames,
                            &mut self.tp_wide_frames,
                            &aligned[..channels],
                        );
                    }
                    let mut outgoing_envelope = None;
                    let limit_peak = if let Some(guard) = self
                        .binaural_guard
                        .as_mut()
                        .filter(|_| self.lookahead >= BINAURAL_MIN_LOOKAHEAD)
                    {
                        let guarded =
                            guard.push(&aligned[..channels], self.smooth_len, self.config.ceiling);
                        if la_xfade_active && guard.fade_len != 0 {
                            let scale = (self.config.ceiling / self.prev_limiter_ceiling).min(1.);
                            outgoing_envelope =
                                Some(guard.fade_envelope(self.prev_limiter_ceiling) * scale);
                        }
                        peak.max(guarded)
                    } else {
                        peak
                    };
                    let oldest = self.frame.saturating_sub(self.peak_window as u64);
                    while self.peak_count > 0 && self.peaks[self.peak_head].index < oldest {
                        self.peak_head += 1;
                        if self.peak_head == peaks_len {
                            self.peak_head = 0;
                        }
                        self.peak_count -= 1;
                    }
                    while self.peak_count > 0 {
                        let mut back = self.peak_head + self.peak_count - 1;
                        if back >= peaks_len {
                            back -= peaks_len;
                        }
                        if self.peaks[back].value > limit_peak {
                            break;
                        }
                        self.peak_count -= 1;
                    }
                    let mut next = self.peak_head + self.peak_count;
                    if next >= peaks_len {
                        next -= peaks_len;
                    }
                    self.peaks[next] = Peak {
                        index: self.frame,
                        value: limit_peak,
                    };
                    self.peak_count += 1;
                    let maximum = self.peaks[self.peak_head].value;
                    let target = if maximum > self.config.ceiling {
                        self.config.ceiling / maximum
                    } else {
                        1.
                    };
                    self.release_gain =
                        target.min(self.release * self.release_gain + (1. - self.release));
                    let smooth_len = self.smooth_len;
                    if smooth_len > 0 {
                        let old = self.smooth_buf[self.smooth_pos];
                        self.smooth_buf[self.smooth_pos] = self.release_gain;
                        self.smooth_pos += 1;
                        if self.smooth_pos == smooth_len {
                            self.smooth_pos = 0;
                            self.smooth_sum = self.smooth_buf[..smooth_len].iter().sum();
                        } else {
                            self.smooth_sum += self.release_gain - old;
                        }
                        self.envelope = (self.smooth_sum / smooth_len as f64).clamp(0., 1.);
                    } else {
                        self.envelope = self.release_gain;
                    }
                    if self.lookahead > 0 {
                        if self.pending_valid_frames < self.lookahead as u64 {
                            if la_xfade_active {
                                defer_la_xfade = true;
                                if self.prev_lookahead == 0 {
                                    if self.prev_limiter_active {
                                        let tap_peak = aligned[..channels]
                                            .iter()
                                            .map(|x| (*x as f64).abs())
                                            .fold(0f64, f64::max);
                                        let tap_env = self.envelope.min(
                                            self.config.ceiling / tap_peak.max(self.config.ceiling),
                                        );
                                        for ch in 0..channels {
                                            output[ch] = (aligned[ch] as f64 * tap_env) as f32;
                                        }
                                    } else {
                                        output.copy_from_slice(&aligned[..channels]);
                                    }
                                } else if self.pending_valid_frames >= self.prev_lookahead as u64 {
                                    let old_read = Self::ring_sub(
                                        pending_write,
                                        self.prev_lookahead as usize,
                                        pending_len,
                                    ) * channels;
                                    if self.prev_limiter_active {
                                        let tap_peak = self.pending[old_read..old_read + channels]
                                            .iter()
                                            .map(|x| (*x as f64).abs())
                                            .fold(0f64, f64::max);
                                        let tap_env =
                                            outgoing_envelope.unwrap_or(self.envelope).min(
                                                self.config.ceiling
                                                    / tap_peak.max(self.config.ceiling),
                                            );
                                        for (out, &prev_sample) in output
                                            .iter_mut()
                                            .zip(&self.pending[old_read..old_read + channels])
                                        {
                                            *out = (prev_sample as f64 * tap_env) as f32;
                                        }
                                    } else {
                                        output.copy_from_slice(
                                            &self.pending[old_read..old_read + channels],
                                        );
                                    }
                                } else {
                                    output.fill(0.);
                                }
                            } else {
                                output.fill(0.);
                            }
                        } else {
                            let read =
                                Self::ring_sub(pending_write, self.lookahead as usize, pending_len)
                                    * channels;
                            let delayed_peak = self.pending[read..read + channels]
                                .iter()
                                .map(|x| (*x as f64).abs())
                                .fold(0f64, f64::max);
                            self.envelope = self
                                .envelope
                                .min(self.config.ceiling / delayed_peak.max(self.config.ceiling));
                            if la_xfade_active {
                                self.write_lookahead_crossfade(
                                    output,
                                    &self.pending[read..read + channels],
                                    &aligned[..channels],
                                    LookaheadCrossfadeParams {
                                        new_env: self.envelope,
                                        pending_write,
                                        pending_len,
                                        check_pending_ring: true,
                                        envelope_ref: outgoing_envelope.unwrap_or(self.envelope),
                                        ceiling: self.config.ceiling,
                                        la_t,
                                    },
                                );
                            } else {
                                for (out, &pending_sample) in
                                    output.iter_mut().zip(&self.pending[read..read + channels])
                                {
                                    *out = (pending_sample as f64 * self.envelope) as f32;
                                }
                            }
                        }
                    } else if la_xfade_active {
                        self.write_lookahead_crossfade(
                            output,
                            &aligned[..channels],
                            &aligned[..channels],
                            LookaheadCrossfadeParams {
                                new_env: self.envelope,
                                pending_write,
                                pending_len,
                                check_pending_ring: use_pending_ring,
                                envelope_ref: self.envelope,
                                ceiling: self.config.ceiling,
                                la_t,
                            },
                        );
                    } else {
                        for ch in 0..channels {
                            output[ch] = (aligned[ch] as f64 * self.envelope) as f32;
                        }
                    }
                }
                if la_xfade_active && !defer_la_xfade {
                    self.lookahead_xfade_left -= 1;
                }
                if use_pending_ring {
                    self.pending_valid_frames = self.pending_valid_frames.saturating_add(1);
                    if aligned_valid {
                        self.serial_pending_valid_frames =
                            self.serial_pending_valid_frames.saturating_add(1);
                    } else {
                        self.serial_pending_valid_frames = 0;
                    }
                    Self::advance_ring_cursor(&mut pending_write, pending_len);
                }
                if crossfading_bypass {
                    let hold_bypass_exit = self.bypass_mix == 1.0
                        && self.target_bypass_mix < self.bypass_mix
                        && !(delay_primed && serial_pending_primed);
                    if !hold_bypass_exit {
                        let delta = self.target_bypass_mix - self.bypass_mix;
                        if delta.abs() <= bypass_step {
                            self.bypass_mix = self.target_bypass_mix;
                        } else {
                            self.bypass_mix += delta.clamp(-bypass_step, bypass_step);
                        }
                    }
                    let mix = self.bypass_mix;
                    if mix == 1.0 {
                        output.copy_from_slice(&dry[..channels]);
                    } else {
                        for ch in 0..channels {
                            output[ch] =
                                ((output[ch] as f64) * (1.0 - mix) + (dry[ch] as f64) * mix) as f32;
                        }
                    }
                    if self.config.bypass != 0
                        && self.bypass_mix == 1.0
                        && self.target_bypass_mix == 1.0
                    {
                        self.clear_convolution_for_full_bypass();
                    }
                    if self.reprime_pending_on_dry
                        && self.bypass_mix == 1.0
                        && self.target_bypass_mix == 1.0
                    {
                        self.serial_pending_valid_frames = 0;
                        self.delay_xfade_left = 0;
                        self.prev_delay_frames = self.config.delay_frames;
                        self.lookahead_xfade_left = 0;
                        self.prev_lookahead = self.lookahead;
                        self.prev_limiter_active = false;
                        self.prev_limiter_envelope = 1.0;
                        self.prev_limiter_ceiling = self.config.ceiling;
                        self.reprime_pending_on_dry = false;
                    }
                }
                if let Some(m) = self.meter.as_ref() {
                    self.pre_peak = self.pre_peak.max(peak);
                    self.peak_hold = self.peak_hold.max(peak);
                    self.post_peak = self.post_peak.max(
                        output
                            .iter()
                            .map(|x| (*x as f64).abs())
                            .fold(0f64, f64::max),
                    );
                    self.window_min_envelope = self.window_min_envelope.min(self.envelope);
                    self.window_frames += 1;
                    if self.envelope < self.limit_threshold {
                        self.limited_frames += 1;
                    }
                    if self.window_frames >= 4800 {
                        let window_reduction =
                            (-20. * self.window_min_envelope.max(1e-12).log10()).max(0.0);
                        self.max_reduction = self.max_reduction.max(window_reduction);
                        use std::sync::atomic::Ordering::Relaxed;
                        for (dst, v) in [
                            (&m.gain, frame_boost_db),
                            (&m.pre, self.pre_peak),
                            (&m.post, self.post_peak),
                            (&m.hold, self.peak_hold),
                            (&m.reduction, window_reduction),
                            (&m.max_reduction, self.max_reduction),
                            (
                                &m.percent,
                                100. * self.limited_frames as f64 / self.window_frames as f64,
                            ),
                        ] {
                            dst.store(v.to_bits(), Relaxed);
                        }
                        m.frames.store(self.frame + 1, Relaxed);
                        self.window_frames = 0;
                        self.limited_frames = 0;
                        self.pre_peak = 0.;
                        self.post_peak = 0.;
                        self.window_min_envelope = 1.;
                    }
                }
                self.frame += 1;
            }
        }
    }
    pub fn finish(&mut self) {
        if !self.finishing {
            self.finishing = true;
            self.tail_left = if self.has_input {
                let eq_tail = if self.target_bypass_mix == 1.0 {
                    if self.bypass_mix == 1.0 {
                        0
                    } else {
                        let wet_frames_left =
                            ((1.0 - self.bypass_mix) * XFADE_FRAMES as f64).ceil() as u32;
                        self.eq.active_tail_frames().min(wet_frames_left)
                    }
                } else {
                    self.eq.active_tail_frames()
                };
                let conv_tail = if self.target_bypass_mix == 1.0 {
                    if self.bypass_mix == 1.0 {
                        0
                    } else {
                        let wet_frames_left =
                            ((1.0 - self.bypass_mix) * XFADE_FRAMES as f64).ceil() as u32;
                        self.active_conv_tail_frames().min(wet_frames_left)
                    }
                } else {
                    self.active_conv_tail_frames()
                };
                let hptf_tail = if (self.config.bypass != 0 && self.bypass_mix == 1.0)
                    || self.hptf_gate[1] == 0.0
                {
                    0
                } else {
                    self.active_hptf_tail_frames()
                };
                self.hptf_gate = [self.hptf_gate[1], self.hptf_gate[1]];
                self.max_delay + self.lookahead + eq_tail + conv_tail + hptf_tail
            } else {
                self.hptf_gate = [self.hptf_gate[1], self.hptf_gate[1]];
                0
            };
        }
    }
    pub fn drain(&mut self, output: &mut [f32]) -> Result<usize, String> {
        if !self.finishing {
            return Err("Input not finished".into());
        }
        let channels = self.channels();
        if output.is_empty() || !output.len().is_multiple_of(channels) {
            return Err("Invalid output block".into());
        }
        let frames = (output.len() / channels).min(self.tail_left as usize);
        if self.frame.checked_add(frames as u64).is_none() {
            return Err("Frame overflow".into());
        }
        let samples = &mut output[..frames * channels];
        samples.fill(0.);
        self.process_unchecked(samples);
        self.tail_left -= frames as u32;
        Ok(frames)
    }
}

// Diagnostic/control API uses the same Rust implementation as the pool writer.
// Normal playback constructs Processor internally and does not call these per block.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_output_dsp_create(config: *const Config) -> *mut std::ffi::c_void {
    std::panic::catch_unwind(|| {
        let Ok(cfg) = (unsafe { read_config_checked(config) }) else {
            return std::ptr::null_mut();
        };
        Processor::new(cfg)
            .map(|p| Box::into_raw(Box::new(p)).cast())
            .unwrap_or(std::ptr::null_mut())
    })
    .unwrap_or(std::ptr::null_mut())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_output_dsp_process(
    handle: *mut std::ffi::c_void,
    op: u32,
    pcm: *mut f32,
    frames: u32,
    channels: u32,
    written: *mut u32,
) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle.is_null() || pcm.is_null() || written.is_null() || frames == 0 || op > 1 {
            return -22;
        }
        let p = unsafe { &mut *handle.cast::<Processor>() };
        if channels as usize != p.channels() {
            return -22;
        }
        let Some(len) = (frames as usize).checked_mul(channels as usize) else {
            return -22;
        };
        if len > isize::MAX as usize / std::mem::size_of::<f32>() {
            return -22;
        }
        let samples = unsafe { std::slice::from_raw_parts_mut(pcm, len) };
        let result = if op == 0 {
            p.process(samples).map(|_| frames as usize)
        } else {
            p.finish();
            p.drain(samples)
        };
        match result {
            Ok(n) => {
                unsafe { *written = n as u32 };
                0
            }
            Err(_) => -1,
        }
    }))
    .unwrap_or(-1000)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_output_dsp_destroy(handle: *mut std::ffi::c_void) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle.cast::<Processor>()) });
    }
}

#[cfg(test)]
mod test_signal_tests {
    use super::*;

    fn rms_of_channel(samples: &[f32], channels: usize, ch: usize) -> f64 {
        let mut sum = 0.0_f64;
        let mut count = 0_usize;
        for frame in samples.chunks_exact(channels) {
            let v = frame[ch] as f64;
            sum += v * v;
            count += 1;
        }
        (sum / count.max(1) as f64).sqrt()
    }

    fn peak_of_channel(samples: &[f32], channels: usize, ch: usize) -> f64 {
        samples
            .chunks_exact(channels)
            .map(|frame| (frame[ch] as f64).abs())
            .fold(0.0_f64, f64::max)
    }

    #[test]
    fn test_signal_validation_enforces_abi_and_safety_ceiling() {
        let valid = TestSignalConfig {
            active: 1,
            waveform: TEST_SIGNAL_WAVEFORM_PINK,
            channel: 11,
            frequency_hz: 1000.0,
            level_dbfs: -20.0,
            ..TestSignalConfig::default()
        };
        assert!(valid.validate(12).is_ok());

        let too_loud = TestSignalConfig {
            level_dbfs: -5.9,
            ..valid
        };
        assert!(too_loud.validate(12).is_err());

        let too_quiet = TestSignalConfig {
            level_dbfs: -60.1,
            ..valid
        };
        assert!(too_quiet.validate(12).is_err());

        let bad_channel = TestSignalConfig {
            channel: 12,
            ..valid
        };
        assert!(bad_channel.validate(12).is_err());

        let bad_freq = TestSignalConfig {
            frequency_hz: 20_001.0,
            ..valid
        };
        assert!(bad_freq.validate(12).is_err());

        let bad_waveform = TestSignalConfig {
            waveform: 3,
            ..valid
        };
        assert!(bad_waveform.validate(12).is_err());

        let stop = TestSignalConfig {
            active: 0,
            ..TestSignalConfig::default()
        };
        assert!(stop.validate(12).is_ok());
    }

    #[test]
    fn test_signal_targets_single_channel_and_mutes_program_audio() {
        let cfg = Config {
            channels: 12,
            limiter: 1,
            ceiling: 0.99,
            lookahead_frames: 48,
            ..Config::default()
        };
        let mut processor = Processor::new(cfg).unwrap();
        let test_ctrl = processor.attach_test_signal_control();

        // Start 1 kHz sine on channel 2 (Center) at -20 dBFS
        test_ctrl
            .publish(TestSignalConfig {
                active: 1,
                waveform: TEST_SIGNAL_WAVEFORM_SINE,
                channel: 2,
                frequency_hz: 1000.0,
                level_dbfs: -20.0,
                ..TestSignalConfig::default()
            })
            .unwrap();

        // Feed 4800 frames (100 ms) of constant DC 0.25 program audio on all 12 channels.
        let mut buf = vec![0.25_f32; 4800 * 12];
        processor.process(&mut buf).unwrap();

        // After the 20 ms ramp (960 frames) + 48 lookahead, inspect steady-state tail (frames 2400..4800)
        let steady = &buf[2400 * 12..];
        let expected_amp = 10.0_f64.powf(-20.0 / 20.0);
        let peak_ch2 = peak_of_channel(steady, 12, 2);
        assert!(
            (peak_ch2 - expected_amp).abs() < 0.005,
            "expected sine peak ~{expected_amp}, got {peak_ch2}"
        );
        for ch in 0..12 {
            if ch == 2 {
                continue;
            }
            let peak = peak_of_channel(steady, 12, ch);
            assert!(
                peak < 1e-6,
                "channel {ch} should be silent, got peak {peak}"
            );
        }

        // Stop test signal and confirm program audio restores cleanly
        test_ctrl
            .publish(TestSignalConfig {
                active: 0,
                ..TestSignalConfig::default()
            })
            .unwrap();
        let mut after_stop = vec![0.25_f32; 4800 * 12];
        processor.process(&mut after_stop).unwrap();
        let restored = &after_stop[2400 * 12..];
        for ch in 0..12 {
            let peak = peak_of_channel(restored, 12, ch);
            assert!(
                (peak - 0.25).abs() < 0.005,
                "channel {ch} program audio should restore to 0.25, got {peak}"
            );
        }
    }

    #[test]
    fn test_signal_pink_and_white_noise_respect_hard_ceiling() {
        for waveform in [TEST_SIGNAL_WAVEFORM_PINK, TEST_SIGNAL_WAVEFORM_WHITE] {
            let cfg = Config {
                channels: 4,
                limiter: 1,
                ceiling: 0.99,
                lookahead_frames: 48,
                ..Config::default()
            };
            let mut processor = Processor::new(cfg).unwrap();
            let test_ctrl = processor.attach_test_signal_control();
            test_ctrl
                .publish(TestSignalConfig {
                    active: 1,
                    waveform,
                    channel: 1,
                    frequency_hz: 1000.0,
                    level_dbfs: -6.0,
                    ..TestSignalConfig::default()
                })
                .unwrap();

            let mut buf = vec![0.0_f32; 9600 * 4];
            processor.process(&mut buf).unwrap();
            let steady = &buf[2400 * 4..];
            let ceiling_amp = 10.0_f64.powf(-6.0 / 20.0);
            let peak = peak_of_channel(steady, 4, 1);
            let rms = rms_of_channel(steady, 4, 1);
            assert!(
                rms > 0.02,
                "waveform {waveform} produced too little energy: rms={rms}"
            );
            assert!(
                peak <= ceiling_amp + 1e-4,
                "waveform {waveform} exceeded -6 dBFS ceiling: peak={peak} > {ceiling_amp}"
            );
            assert!(peak_of_channel(steady, 4, 0) < 1e-6);
            assert!(peak_of_channel(steady, 4, 2) < 1e-6);
            assert!(peak_of_channel(steady, 4, 3) < 1e-6);
        }
    }

    #[test]
    fn test_signal_channel_switch_and_stop_have_smooth_20ms_ramps() {
        let cfg = Config {
            channels: 4,
            limiter: 0,
            lookahead_frames: 0,
            ..Config::default()
        };
        let mut processor = Processor::new(cfg).unwrap();
        let test_ctrl = processor.attach_test_signal_control();

        // Start 400 Hz sine at -12 dBFS on channel 0
        test_ctrl
            .publish(TestSignalConfig {
                active: 1,
                waveform: TEST_SIGNAL_WAVEFORM_SINE,
                channel: 0,
                frequency_hz: 400.0,
                level_dbfs: -12.0,
                ..TestSignalConfig::default()
            })
            .unwrap();
        let mut block1 = vec![0.0_f32; 2400 * 4];
        processor.process(&mut block1).unwrap();

        // Switch immediately to channel 1
        test_ctrl
            .publish(TestSignalConfig {
                active: 1,
                waveform: TEST_SIGNAL_WAVEFORM_SINE,
                channel: 1,
                frequency_hz: 400.0,
                level_dbfs: -12.0,
                ..TestSignalConfig::default()
            })
            .unwrap();
        let mut block2 = vec![0.0_f32; 2400 * 4];
        processor.process(&mut block2).unwrap();

        // Check max adjacent sample step across the switch boundary on ch 0 and ch 1
        // For a 400 Hz sine at -12 dBFS (amp ~0.251), max natural slope is 2*pi*400/48000 * 0.251 ~= 0.0132
        let mut combined = Vec::with_capacity(block1.len() + block2.len());
        combined.extend_from_slice(&block1);
        combined.extend_from_slice(&block2);
        for ch in [0_usize, 1_usize] {
            let mut max_step = 0.0_f64;
            let frames = combined.len() / 4;
            for f in 1..frames {
                let prev = combined[(f - 1) * 4 + ch] as f64;
                let curr = combined[f * 4 + ch] as f64;
                max_step = max_step.max((curr - prev).abs());
            }
            assert!(
                max_step < 0.02,
                "discontinuity detected on channel {ch}: max_step={max_step}"
            );
        }
        // After 20 ms ramp, channel 0 is silent and channel 1 is active
        let tail = &block2[1200 * 4..];
        assert!(peak_of_channel(tail, 4, 0) < 1e-6);
        assert!(peak_of_channel(tail, 4, 1) > 0.2);
    }

    #[test]
    fn test_signal_receives_live_trim_and_limiter_protection() {
        let mut cfg = Config {
            channels: 2,
            limiter: 1,
            ceiling: 0.5,
            lookahead_frames: 48,
            ..Config::default()
        };
        let mut processor = Processor::new(cfg).unwrap();
        let live = processor.attach_live_control();
        let test_ctrl = processor.attach_test_signal_control();

        // Start 1 kHz sine at -20 dBFS (amp 0.1) on channel 0
        test_ctrl
            .publish(TestSignalConfig {
                active: 1,
                waveform: TEST_SIGNAL_WAVEFORM_SINE,
                channel: 0,
                frequency_hz: 1000.0,
                level_dbfs: -20.0,
                ..TestSignalConfig::default()
            })
            .unwrap();
        let mut buf1 = vec![0.0_f32; 4800 * 2];
        processor.process(&mut buf1).unwrap();
        let baseline_peak = peak_of_channel(&buf1[2400 * 2..], 2, 0);
        assert!((baseline_peak - 0.1).abs() < 0.005);

        // Apply live trim +6 dB (linear 2.0) on channel 0
        cfg.trim[0] = 2.0;
        live.publish(cfg).unwrap();
        let mut buf2 = vec![0.0_f32; 4800 * 2];
        processor.process(&mut buf2).unwrap();
        let trimmed_peak = peak_of_channel(&buf2[3600 * 2..], 2, 0);
        assert!(
            (trimmed_peak - 0.2).abs() < 0.01,
            "expected live trim to double peak to ~0.2, got {trimmed_peak}"
        );

        // Apply extreme live trim (linear 10.0 -> would be 1.0 > ceiling 0.5) and verify limiter clamps
        cfg.trim[0] = 10.0;
        live.publish(cfg).unwrap();
        let mut buf3 = vec![0.0_f32; 4800 * 2];
        processor.process(&mut buf3).unwrap();
        let limited_peak = peak_of_channel(&buf3[3600 * 2..], 2, 0);
        assert!(
            limited_peak <= 0.505,
            "safety limiter must clamp active test signal to ceiling 0.5, got {limited_peak}"
        );
    }

    #[test]
    fn test_signal_channel_switch_preserves_outgoing_level_and_generator_state() {
        let cfg = Config {
            channels: 2,
            limiter: 0,
            lookahead_frames: 0,
            ..Config::default()
        };
        let mut processor = Processor::new(cfg).unwrap();
        let test_ctrl = processor.attach_test_signal_control();

        // Start L (ch 0) with a 400 Hz sine at -60 dBFS (amp = 0.001)
        let amp_neg60 = 10.0_f64.powf(-60.0 / 20.0);
        let amp_neg6 = 10.0_f64.powf(-6.0 / 20.0);
        test_ctrl
            .publish(TestSignalConfig {
                active: 1,
                waveform: TEST_SIGNAL_WAVEFORM_SINE,
                channel: 0,
                frequency_hz: 400.0,
                level_dbfs: -60.0,
                ..TestSignalConfig::default()
            })
            .unwrap();
        let mut block1 = vec![0.0_f32; 2400 * 2];
        processor.process(&mut block1).unwrap();
        let l_steady_peak = peak_of_channel(&block1[1200 * 2..], 2, 0);
        assert!(
            (l_steady_peak - amp_neg60).abs() < 5e-5,
            "expected L steady peak near -60 dBFS ({amp_neg60}), got {l_steady_peak}"
        );

        // Switch immediately to R (ch 1) with white noise at -6 dBFS (+54 dB higher)
        test_ctrl
            .publish(TestSignalConfig {
                active: 1,
                waveform: TEST_SIGNAL_WAVEFORM_WHITE,
                channel: 1,
                frequency_hz: 2000.0,
                level_dbfs: -6.0,
                ..TestSignalConfig::default()
            })
            .unwrap();
        let mut block2 = vec![0.0_f32; 2400 * 2];
        processor.process(&mut block2).unwrap();

        // Outgoing channel L must stay strictly bounded by its previous -60 dBFS amplitude
        // throughout the 20 ms fade-out (no +54 dB jump) and preserve continuous sine phase.
        let l_fade_peak = peak_of_channel(&block2, 2, 0);
        assert!(
            l_fade_peak <= amp_neg60 + 1e-5,
            "outgoing channel L jumped above -60 dBFS during fade-out: peak={l_fade_peak}, limit={amp_neg60}"
        );

        // Check continuity across the switch boundary on L (400 Hz sine at -60 dBFS max slope ~5.24e-5)
        let mut max_step_l = 0.0_f64;
        let last_block1_l = block1[block1.len() - 2] as f64;
        max_step_l = max_step_l.max((block2[0] as f64 - last_block1_l).abs());
        for f in 1..(block2.len() / 2) {
            let prev = block2[(f - 1) * 2] as f64;
            let curr = block2[f * 2] as f64;
            max_step_l = max_step_l.max((curr - prev).abs());
        }
        assert!(
            max_step_l < 1e-4,
            "outgoing channel L had waveform/phase discontinuity during fade-out: max_step={max_step_l}"
        );

        // After 20 ms fade, L is silent and R has ramped up to -6 dBFS white noise
        assert!(peak_of_channel(&block2[1200 * 2..], 2, 0) < 1e-6);
        let r_peak = peak_of_channel(&block2[1200 * 2..], 2, 1);
        assert!(
            r_peak > 0.35 && r_peak <= amp_neg6 + 0.005,
            "incoming channel R did not reach -6 dBFS cleanly: peak={r_peak}"
        );

        // Also verify pink noise at -60 dBFS -> sine at -6 dBFS bounds outgoing channel peak
        test_ctrl
            .publish(TestSignalConfig {
                active: 1,
                waveform: TEST_SIGNAL_WAVEFORM_PINK,
                channel: 0,
                frequency_hz: 1000.0,
                level_dbfs: -60.0,
                ..TestSignalConfig::default()
            })
            .unwrap();
        let mut block3 = vec![0.0_f32; 2400 * 2];
        processor.process(&mut block3).unwrap();

        test_ctrl
            .publish(TestSignalConfig {
                active: 1,
                waveform: TEST_SIGNAL_WAVEFORM_SINE,
                channel: 1,
                frequency_hz: 1000.0,
                level_dbfs: -6.0,
                ..TestSignalConfig::default()
            })
            .unwrap();
        let mut block4 = vec![0.0_f32; 2400 * 2];
        processor.process(&mut block4).unwrap();
        let l_pink_fade_peak = peak_of_channel(&block4, 2, 0);
        assert!(
            l_pink_fade_peak <= amp_neg60 + 1e-5,
            "outgoing pink-noise channel L jumped above -60 dBFS during fade-out: peak={l_pink_fade_peak}"
        );
    }

    #[test]
    fn test_signal_compatible_with_tiled_eq_dsp_path() {
        let mut cfg = Config {
            channels: 4,
            sample_rate: 48000,
            limiter: 0,
            lookahead_frames: 0,
            eq_enabled: 1,
            eq_global_count: 1,
            ..Config::default()
        };
        cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 1000.0,
            gain_db: 6.0,
            q: 1.0,
        };

        let mut tiled_proc = Processor::new(cfg).unwrap();
        let tiled_ctrl = tiled_proc.attach_test_signal_control();
        let mut single_proc = Processor::new(cfg).unwrap();
        let single_ctrl = single_proc.attach_test_signal_control();

        let start_cfg = TestSignalConfig {
            active: 1,
            waveform: TEST_SIGNAL_WAVEFORM_SINE,
            channel: 0,
            frequency_hz: 1000.0,
            level_dbfs: -20.0,
            ..TestSignalConfig::default()
        };
        tiled_ctrl.publish(start_cfg).unwrap();
        single_ctrl.publish(start_cfg).unwrap();

        // Multi-tile block (2400 frames = 37.5 x EQ_TILE_FRAMES) vs single-frame processing
        let mut tiled_buf = vec![0.15_f32; 2400 * 4];
        tiled_proc.process(&mut tiled_buf).unwrap();
        let mut single_buf = vec![0.15_f32; 2400 * 4];
        for frame in single_buf.chunks_exact_mut(4) {
            single_proc.process(frame).unwrap();
        }

        let max_diff = tiled_buf
            .iter()
            .zip(&single_buf)
            .map(|(a, b)| (*a as f64 - *b as f64).abs())
            .fold(0.0_f64, f64::max);
        assert!(
            max_diff < 1e-6,
            "tiled DSP path diverged from single-frame processing with active test signal: max_diff={max_diff}"
        );

        // Steady-state 1 kHz sine at -20 dBFS (0.1) boosted by +6 dB peaking EQ (~0.2)
        let steady = &tiled_buf[1400 * 4..];
        let peak_ch0 = peak_of_channel(steady, 4, 0);
        assert!(
            (peak_ch0 - 0.2).abs() < 0.01,
            "expected +6 dB tiled EQ boost on 1 kHz test sine (~0.2), got {peak_ch0}"
        );
        for ch in 1..4 {
            assert!(
                peak_of_channel(steady, 4, ch) < 1e-5,
                "inactive channel {ch} should stay silent under tiled EQ"
            );
        }

        // Switch from -60 dBFS on ch 0 to -6 dBFS on ch 1 through steady-state tiled EQ
        let quiet_cfg = TestSignalConfig {
            active: 1,
            waveform: TEST_SIGNAL_WAVEFORM_SINE,
            channel: 0,
            frequency_hz: 1000.0,
            level_dbfs: -60.0,
            ..TestSignalConfig::default()
        };
        tiled_ctrl.publish(quiet_cfg).unwrap();
        let mut quiet_buf = vec![0.0_f32; 2400 * 4];
        tiled_proc.process(&mut quiet_buf).unwrap();

        let loud_switch_cfg = TestSignalConfig {
            active: 1,
            waveform: TEST_SIGNAL_WAVEFORM_SINE,
            channel: 1,
            frequency_hz: 1000.0,
            level_dbfs: -6.0,
            ..TestSignalConfig::default()
        };
        tiled_ctrl.publish(loud_switch_cfg).unwrap();
        let mut switch_buf = vec![0.0_f32; 2400 * 4];
        tiled_proc.process(&mut switch_buf).unwrap();

        // Outgoing ch 0 at -60 dBFS boosted by +6 dB EQ stays bounded near 0.002 (never jumps toward -6 dBFS)
        let amp_neg60_plus_6db = 10.0_f64.powf((-60.0 + 6.0) / 20.0);
        let ch0_fade_peak = peak_of_channel(&switch_buf, 4, 0);
        assert!(
            ch0_fade_peak <= amp_neg60_plus_6db + 2e-4,
            "outgoing ch 0 exceeded -54 dBFS bound under tiled EQ: peak={ch0_fade_peak}"
        );
        assert!(peak_of_channel(&switch_buf[1400 * 4..], 4, 0) < 1e-6);
    }

    #[test]
    fn test_signal_respects_per_channel_mute_invert_and_solo_mask() {
        let base_cfg = Config {
            channels: 4,
            sample_rate: 48000,
            limiter: 0,
            lookahead_frames: 0,
            ..Config::default()
        };

        // 1) Polarity inversion: 1 kHz sine at -20 dBFS (0.1) on ch 0 with invert_mask = 1<<0
        //    must match exact negation of uninverted reference at the same magnitude.
        let mut ref_proc = Processor::new(base_cfg).unwrap();
        let ref_ctrl = ref_proc.attach_test_signal_control();
        let mut inv_cfg = base_cfg;
        inv_cfg.invert_mask = 1 << 0;
        let mut inv_proc = Processor::new(inv_cfg).unwrap();
        let inv_ctrl = inv_proc.attach_test_signal_control();

        let ch0_sine = TestSignalConfig {
            active: 1,
            waveform: TEST_SIGNAL_WAVEFORM_SINE,
            channel: 0,
            frequency_hz: 1000.0,
            level_dbfs: -20.0,
            ..TestSignalConfig::default()
        };
        ref_ctrl.publish(ch0_sine).unwrap();
        inv_ctrl.publish(ch0_sine).unwrap();

        let mut ref_buf = vec![0.0_f32; 2400 * 4];
        let mut inv_buf = vec![0.0_f32; 2400 * 4];
        ref_proc.process(&mut ref_buf).unwrap();
        inv_proc.process(&mut inv_buf).unwrap();

        let ref_steady = &ref_buf[1200 * 4..];
        let inv_steady = &inv_buf[1200 * 4..];
        let ref_peak = peak_of_channel(ref_steady, 4, 0);
        let inv_peak = peak_of_channel(inv_steady, 4, 0);
        assert!(
            (ref_peak - 0.1).abs() < 0.005 && (inv_peak - 0.1).abs() < 0.005,
            "expected -20 dBFS peak ~0.1 on ch 0, got ref={ref_peak} inv={inv_peak}"
        );
        let mut max_polarity_err = 0.0_f64;
        for (r, i) in ref_steady.chunks_exact(4).zip(inv_steady.chunks_exact(4)) {
            max_polarity_err = max_polarity_err.max((r[0] as f64 + i[0] as f64).abs());
        }
        assert!(
            max_polarity_err < 1e-5,
            "inverted test signal must be exact 180-degree negation: max_err={max_polarity_err}"
        );
        for ch in 1..4 {
            assert!(peak_of_channel(inv_steady, 4, ch) < 1e-6);
        }

        // 2) Muted channel: mute_mask = 1<<0 silences ch 0 test signal with zero bleed;
        //    live unmute restores ch 0 to calibrated level smoothly.
        let mut muted_cfg = base_cfg;
        muted_cfg.mute_mask = 1 << 0;
        let mut proc = Processor::new(muted_cfg).unwrap();
        let live = proc.attach_live_control();
        let test_ctrl = proc.attach_test_signal_control();
        test_ctrl.publish(ch0_sine).unwrap();

        let mut muted_buf = vec![0.2_f32; 2400 * 4];
        proc.process(&mut muted_buf).unwrap();
        let muted_tail = &muted_buf[1200 * 4..];
        for ch in 0..4 {
            assert!(
                peak_of_channel(muted_tail, 4, ch) < 1e-6,
                "muted test channel {ch} should be completely silent"
            );
        }

        muted_cfg.mute_mask = 0;
        live.publish(muted_cfg).unwrap();
        let mut unmuted_buf = vec![0.2_f32; 4800 * 4];
        proc.process(&mut unmuted_buf).unwrap();
        let unmuted_peak = peak_of_channel(&unmuted_buf[3600 * 4..], 4, 0);
        assert!(
            (unmuted_peak - 0.1).abs() < 0.005,
            "unmuting ch 0 should restore -20 dBFS test signal (~0.1), got {unmuted_peak}"
        );
        for ch in 1..4 {
            assert!(peak_of_channel(&unmuted_buf[3600 * 4..], 4, ch) < 1e-6);
        }

        // 3) Ephemeral Solo on ch 1 (mute_mask sets all non-soloed channels 0, 2, 3 and clears ch 1):
        //    - Testing non-soloed ch 0 is silenced with zero bleed onto soloed ch 1.
        //    - Testing soloed ch 1 plays at calibrated level (with trim & invert applied).
        //    - Clearing Solo restores testing on ch 0.
        let mut solo_cfg = base_cfg;
        solo_cfg.mute_mask = (1 << 0) | (1 << 2) | (1 << 3);
        solo_cfg.invert_mask = 1 << 1;
        solo_cfg.trim[1] = 1.5;
        live.publish(solo_cfg).unwrap();
        let mut solo_muted_test = vec![0.0_f32; 4800 * 4];
        proc.process(&mut solo_muted_test).unwrap();
        let solo_muted_tail = &solo_muted_test[3600 * 4..];
        for ch in 0..4 {
            assert!(
                peak_of_channel(solo_muted_tail, 4, ch) < 1e-6,
                "testing non-soloed ch 0 must not bleed onto channel {ch}"
            );
        }

        let ch1_sine = TestSignalConfig {
            channel: 1,
            ..ch0_sine
        };
        test_ctrl.publish(ch1_sine).unwrap();
        let mut solo_active_test = vec![0.0_f32; 4800 * 4];
        proc.process(&mut solo_active_test).unwrap();
        let solo_active_tail = &solo_active_test[3600 * 4..];
        let ch1_peak = peak_of_channel(solo_active_tail, 4, 1);
        assert!(
            (ch1_peak - 0.15).abs() < 0.01,
            "soloed ch 1 with trim=1.5 should play at ~0.15, got {ch1_peak}"
        );
        for ch in [0, 2, 3] {
            assert!(
                peak_of_channel(solo_active_tail, 4, ch) < 1e-6,
                "non-soloed channel {ch} must stay silent while testing soloed ch 1"
            );
        }

        // Clear Solo and switch back to ch 0 -> ch 0 plays at -20 dBFS (~0.1)
        solo_cfg.mute_mask = 0;
        live.publish(solo_cfg).unwrap();
        test_ctrl.publish(ch0_sine).unwrap();
        let mut cleared_solo_buf = vec![0.0_f32; 4800 * 4];
        proc.process(&mut cleared_solo_buf).unwrap();
        let ch0_restored = peak_of_channel(&cleared_solo_buf[3600 * 4..], 4, 0);
        assert!(
            (ch0_restored - 0.1).abs() < 0.005,
            "clearing Solo should restore ch 0 test signal (~0.1), got {ch0_restored}"
        );
        for ch in 1..4 {
            assert!(peak_of_channel(&cleared_solo_buf[3600 * 4..], 4, ch) < 1e-6);
        }
    }

    #[test]
    fn test_signal_blocked_under_global_bypass_and_stops_cleanly_on_bypass_entry() {
        const CHANNELS: usize = 12;
        const TARGET_CH: usize = 2;
        const SOLO_OTHER_CH: usize = 1;
        const CEILING: f64 = 0.05;

        let make_cfg = |bypass: u32, mute_mask: u32, with_eq_delay: bool| {
            let mut cfg = Config {
                channels: CHANNELS as u32,
                sample_rate: 48_000,
                bypass,
                master: 1.0,
                limiter: 1,
                ceiling: CEILING,
                release_ms: 40.0,
                lookahead_frames: 0,
                mute_mask,
                ..Config::default()
            };
            if with_eq_delay {
                cfg.eq_enabled = 1;
                cfg.eq_global_count = 1;
                cfg.eq_global_bands[0] = EqBand {
                    enabled: 1,
                    filter_type: EQ_FILTER_PK,
                    frequency_hz: 1000.0,
                    gain_db: 3.0,
                    q: 1.0,
                };
                cfg.delay_frames[TARGET_CH] = 24;
            }
            cfg
        };

        let sine_20db = TestSignalConfig {
            active: 1,
            waveform: TEST_SIGNAL_WAVEFORM_SINE,
            channel: TARGET_CH as u32,
            frequency_hz: 1000.0,
            level_dbfs: -20.0, // 0.1 linear amplitude (> 0.05 limiter ceiling)
            ..TestSignalConfig::default()
        };

        let non_solo_mask = ((1u32 << CHANNELS) - 1) & !(1u32 << SOLO_OTHER_CH);

        for with_eq_delay in [false, true] {
            // A) Starting with bypass=1 blocks test playback across normal, muted, and non-soloed
            //    configurations and preserves bit-exact program audio.
            for mute_mask in [0u32, 1u32 << TARGET_CH, non_solo_mask] {
                let cfg = make_cfg(1, mute_mask, with_eq_delay);
                let mut proc = Processor::new(cfg).unwrap();
                let test_ctrl = proc.attach_test_signal_control();
                test_ctrl.publish(sine_20db).unwrap();

                let mut silent = vec![0.0_f32; 2400 * CHANNELS];
                proc.process(&mut silent).unwrap();
                for ch in 0..CHANNELS {
                    assert!(
                        peak_of_channel(&silent, CHANNELS, ch) < 1e-6,
                        "bypass=1 (eq_delay={with_eq_delay}, mute_mask={mute_mask:#x}) must block test tone on ch {ch}"
                    );
                }

                // Normal program audio remains bit-exact under bypass=1.
                let mut program = vec![0.37_f32; 512 * CHANNELS];
                let expected = program.clone();
                proc.process(&mut program).unwrap();
                assert_eq!(
                    program, expected,
                    "normal program-audio bypass must stay bit-exact"
                );
            }

            // B) Live transition into bypass=1 mid-tone on an unmuted channel:
            //    - While bypass=0: peak is capped at 0.05 ceiling.
            //    - Entering bypass=1: peak NEVER exceeds 0.05 (never jumps to 0.1), fades to 0.0
            //      on silent input, and restores dry program audio after the ramp.
            //    - Exiting bypass back to 0 does NOT spontaneously restart the tone.
            {
                let mut cfg = make_cfg(0, 0, with_eq_delay);
                let mut proc = Processor::new(cfg).unwrap();
                let live = proc.attach_live_control();
                let test_ctrl = proc.attach_test_signal_control();
                test_ctrl.publish(sine_20db).unwrap();

                let mut active_buf = vec![0.0_f32; 2400 * CHANNELS];
                proc.process(&mut active_buf).unwrap();
                let active_peak =
                    peak_of_channel(&active_buf[1200 * CHANNELS..], CHANNELS, TARGET_CH);
                assert!(
                    active_peak > 0.04 && active_peak <= CEILING + 1e-3,
                    "normal active tone (eq_delay={with_eq_delay}) should be limited near 0.05, got {active_peak}"
                );

                // Enter global DSP bypass mid-tone with silent program input
                cfg.bypass = 1;
                live.publish(cfg).unwrap();
                let mut enter_buf = vec![0.0_f32; 2400 * CHANNELS];
                proc.process(&mut enter_buf).unwrap();
                let transition_peak = peak_of_channel(&enter_buf, CHANNELS, TARGET_CH);
                assert!(
                    transition_peak <= CEILING + 1e-3,
                    "entering bypass mid-tone (eq_delay={with_eq_delay}) must never leak un-limited 0.1 tone, got {transition_peak}"
                );
                let settled_peak =
                    peak_of_channel(&enter_buf[1200 * CHANNELS..], CHANNELS, TARGET_CH);
                assert!(
                    settled_peak < 1e-6,
                    "tone must be silent after entering bypass (eq_delay={with_eq_delay}), got {settled_peak}"
                );

                // Program audio is now bit-exact dry passthrough under bypass=1
                let mut prog_buf = vec![0.42_f32; 512 * CHANNELS];
                let expected_prog = prog_buf.clone();
                proc.process(&mut prog_buf).unwrap();
                assert_eq!(prog_buf, expected_prog);

                // Exiting bypass back to 0 must NOT spontaneously re-enable the stopped test tone
                cfg.bypass = 0;
                live.publish(cfg).unwrap();
                let mut exit_buf = vec![0.0_f32; 2400 * CHANNELS];
                proc.process(&mut exit_buf).unwrap();
                let exit_tail = &exit_buf[1200 * CHANNELS..];
                for ch in 0..CHANNELS {
                    assert!(
                        peak_of_channel(exit_tail, CHANNELS, ch) < 1e-6,
                        "exiting bypass must not restart stopped test tone on ch {ch}"
                    );
                }
            }

            // C) Live transition into bypass=1 mid-tone on a muted channel and on a non-soloed
            //    channel (Solo of another channel): peak must remain 0.0 throughout and after
            //    bypass entry (zero audible leak).
            for (label, mute_mask) in [("muted", 1u32 << TARGET_CH), ("non-soloed", non_solo_mask)]
            {
                let mut cfg = make_cfg(0, mute_mask, with_eq_delay);
                let mut proc = Processor::new(cfg).unwrap();
                let live = proc.attach_live_control();
                let test_ctrl = proc.attach_test_signal_control();
                test_ctrl.publish(sine_20db).unwrap();

                let mut muted_active = vec![0.0_f32; 2400 * CHANNELS];
                proc.process(&mut muted_active).unwrap();
                for ch in 0..CHANNELS {
                    assert!(
                        peak_of_channel(&muted_active, CHANNELS, ch) < 1e-6,
                        "{label} channel (eq_delay={with_eq_delay}) must be silent before bypass on ch {ch}"
                    );
                }

                cfg.bypass = 1;
                live.publish(cfg).unwrap();
                let mut muted_bypass = vec![0.0_f32; 2400 * CHANNELS];
                proc.process(&mut muted_bypass).unwrap();
                for ch in 0..CHANNELS {
                    assert!(
                        peak_of_channel(&muted_bypass, CHANNELS, ch) < 1e-6,
                        "{label} channel (eq_delay={with_eq_delay}) must not leak test tone when entering bypass on ch {ch}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_signal_with_loaded_ir_eq_change_and_bypass_without_leak() {
        const CHANNELS: usize = 12;
        const TARGET_CH: usize = 2;

        // Multi-tap IR: inverted direct tap (-0.5) plus delayed echo at tap 512 (+0.25).
        let mut ir = vec![0.0_f32; 513];
        ir[0] = -0.5;
        ir[512] = 0.25;
        let bank_a = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir.as_slice()); CHANNELS],
            true,
            0.0,
        )
        .unwrap();
        let bank_a_repeat = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir.as_slice()); CHANNELS],
            true,
            0.0,
        )
        .unwrap();

        let mut cfg = Config {
            channels: CHANNELS as u32,
            sample_rate: 48_000,
            bypass: 0,
            master: 1.0,
            limiter: 1,
            ceiling: 0.5,
            release_ms: 40.0,
            lookahead_frames: 0,
            ..Config::default()
        };
        let mut proc = Processor::new(cfg).unwrap();
        let live = proc.attach_live_control();
        let live_conv = proc.attach_live_convolution();
        let test_ctrl = proc.attach_test_signal_control();
        live_conv.publish(Some(Box::new(bank_a))).unwrap();

        // Warm convolution mix to 1.0 on silence.
        let mut warm = vec![0.0_f32; 512 * CHANNELS];
        proc.process(&mut warm).unwrap();

        // 1) Start 1 kHz -20 dBFS sine test tone on channel 2 with loaded IR, then stop cleanly.
        let sine_20db = TestSignalConfig {
            active: 1,
            waveform: TEST_SIGNAL_WAVEFORM_SINE,
            channel: TARGET_CH as u32,
            frequency_hz: 1000.0,
            level_dbfs: -20.0, // 0.1 linear peak
            ..TestSignalConfig::default()
        };
        test_ctrl.publish(sine_20db).unwrap();

        let mut active_buf = vec![0.0_f32; 2400 * CHANNELS];
        proc.process(&mut active_buf).unwrap();
        let baseline_peak = peak_of_channel(&active_buf[1400 * CHANNELS..], CHANNELS, TARGET_CH);
        assert!(
            baseline_peak > 0.03 && baseline_peak < 0.09,
            "convolved -20 dBFS sine should be shaped by multi-tap IR, got peak={baseline_peak}"
        );
        for ch in 0..CHANNELS {
            if ch != TARGET_CH {
                assert!(
                    peak_of_channel(&active_buf, CHANNELS, ch) < 1e-6,
                    "non-target channel {ch} must remain silent while testing ch {TARGET_CH}"
                );
            }
        }

        // Stop test tone and confirm smooth ramp to silence including IR tail.
        test_ctrl.publish(TestSignalConfig::default()).unwrap();
        let mut stop_buf = vec![0.0_f32; 3000 * CHANNELS];
        proc.process(&mut stop_buf).unwrap();
        for ch in 0..CHANNELS {
            assert!(
                peak_of_channel(&stop_buf[2000 * CHANNELS..], CHANNELS, ch) < 1e-6,
                "stopped test tone + IR tail must settle to silence on ch {ch}"
            );
        }

        // 2) Restart test tone and change EQ (+6 dB peak at 1 kHz) live while playing with unchanged IR.
        test_ctrl.publish(sine_20db).unwrap();
        let mut restart_buf = vec![0.0_f32; 2400 * CHANNELS];
        proc.process(&mut restart_buf).unwrap();
        let pre_eq_peak = peak_of_channel(&restart_buf[1400 * CHANNELS..], CHANNELS, TARGET_CH);

        cfg.eq_enabled = 1;
        cfg.eq_global_count = 1;
        cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 1000.0,
            gain_db: 6.0,
            q: 1.0,
        };
        live.publish(cfg).unwrap();
        live_conv.publish(Some(Box::new(bank_a_repeat))).unwrap();

        let mut eq_buf = vec![0.0_f32; 2400 * CHANNELS];
        proc.process(&mut eq_buf).unwrap();
        let post_eq_peak = peak_of_channel(&eq_buf[1400 * CHANNELS..], CHANNELS, TARGET_CH);
        assert!(
            post_eq_peak > pre_eq_peak * 1.6 && post_eq_peak <= 0.5 + 1e-3,
            "live +6 dB EQ boost while playing with loaded IR should raise peak from {pre_eq_peak} to ~2x, got {post_eq_peak}"
        );
        for ch in 0..CHANNELS {
            if ch != TARGET_CH {
                assert!(
                    peak_of_channel(&eq_buf, CHANNELS, ch) < 1e-6,
                    "EQ change while playing must not leak to non-target ch {ch}"
                );
            }
        }

        // 3) Switch into bypass mid-tone with loaded multi-tap IR + EQ:
        //    no generated signal leaks in bypass, dry program audio is bit-exact,
        //    and exiting bypass later neither restarts the tone nor leaks a stale IR echo tail.
        cfg.bypass = 1;
        live.publish(cfg).unwrap();
        let mut bypass_enter = vec![0.0_f32; 2400 * CHANNELS];
        proc.process(&mut bypass_enter).unwrap();
        assert!(
            peak_of_channel(&bypass_enter, CHANNELS, TARGET_CH) <= 0.5 + 1e-3,
            "entering bypass mid-tone with IR + EQ must stay within ceiling"
        );
        for ch in 0..CHANNELS {
            assert!(
                peak_of_channel(&bypass_enter[1200 * CHANNELS..], CHANNELS, ch) < 1e-6,
                "bypassed output must not leak generated signal on ch {ch}"
            );
        }

        let mut dry_program = vec![0.37_f32; 512 * CHANNELS];
        let expected_dry = dry_program.clone();
        proc.process(&mut dry_program).unwrap();
        assert_eq!(
            dry_program, expected_dry,
            "program audio must remain bit-exact under bypass after stopping tone"
        );

        // Settle warmed EQ to silence while still in bypass, then exit bypass:
        // must neither restart the tone nor leak any stale test-tone IR echo tail.
        let mut quiet_bypass = vec![0.0_f32; 1200 * CHANNELS];
        proc.process(&mut quiet_bypass).unwrap();
        cfg.bypass = 0;
        live.publish(cfg).unwrap();
        let mut exit_silence = vec![0.0_f32; 2400 * CHANNELS];
        proc.process(&mut exit_silence).unwrap();
        for ch in 0..CHANNELS {
            assert!(
                peak_of_channel(&exit_silence, CHANNELS, ch) < 1e-6,
                "exiting bypass must not restart tone or leak stale test-tone IR tail on ch {ch}"
            );
        }
        live_conv.reclaim_retired();
    }

    #[test]
    fn bypass_exit_with_multi_tap_ir_is_block_size_invariant_and_silent() {
        const CHANNELS: usize = 2;
        const BYPASS_FRAMES: usize = 96_000;

        let make_delay_ir = |taps: usize| -> Vec<f32> {
            let mut ir = vec![0.0_f32; taps];
            ir[taps - 1] = 1.0;
            ir
        };

        let run_case = |taps: usize,
                        limiter: u32,
                        lookahead_frames: u32,
                        block_size: usize,
                        solo_r_on_exit: bool| {
            let ir = make_delay_ir(taps);
            let bank_initial = crate::convolution::ConvolverBank::from_impulses(
                &[Some(ir.as_slice()), Some(ir.as_slice())],
                true,
                0.0,
            )
            .unwrap();
            let bank_same_on_exit = crate::convolution::ConvolverBank::from_impulses(
                &[Some(ir.as_slice()), Some(ir.as_slice())],
                true,
                0.0,
            )
            .unwrap();

            let mut cfg = Config {
                channels: CHANNELS as u32,
                sample_rate: 48_000,
                bypass: 0,
                master: 1.0,
                limiter,
                ceiling: 0.9,
                release_ms: 40.0,
                lookahead_frames,
                ..Config::default()
            };
            let mut proc = Processor::new(cfg).unwrap();
            let live = proc.attach_live_control();
            let live_conv = proc.attach_live_convolution();
            let test_ctrl = proc.attach_test_signal_control();
            live_conv.publish(Some(Box::new(bank_initial))).unwrap();

            // Warm convolution mix to 1.0 on silence.
            let mut warm = vec![0.0_f32; 512 * CHANNELS];
            proc.process(&mut warm).unwrap();

            // Start 1 kHz -20 dBFS sine tone on Left (channel 0) and fill the IR delay line.
            let sine_20db = TestSignalConfig {
                active: 1,
                waveform: TEST_SIGNAL_WAVEFORM_SINE,
                channel: 0,
                frequency_hz: 1000.0,
                level_dbfs: -20.0,
                ..TestSignalConfig::default()
            };
            test_ctrl.publish(sine_20db).unwrap();
            let active_frames = (taps + 2400).min(72_000);
            let mut active = vec![0.0_f32; active_frames * CHANNELS];
            proc.process(&mut active).unwrap();
            let tail_start = active_frames.saturating_sub(1200) * CHANNELS;
            let active_peak_l = peak_of_channel(&active[tail_start..], CHANNELS, 0);
            assert!(
                active_peak_l > 0.08,
                "expected -20 dBFS tone on L through {taps}-tap IR, got {active_peak_l}"
            );

            // Stop tone and enable bypass, then process 96,000 frames of silence in `block_size` chunks.
            test_ctrl.publish(TestSignalConfig::default()).unwrap();
            cfg.bypass = 1;
            live.publish(cfg).unwrap();
            let mut remaining = BYPASS_FRAMES;
            let mut chunk = vec![0.0_f32; block_size * CHANNELS];
            while remaining > 0 {
                let n = remaining.min(block_size);
                let slice = &mut chunk[..n * CHANNELS];
                slice.fill(0.0);
                proc.process(slice).unwrap();
                remaining -= n;
            }

            // Exit bypass with the same IR and NO new test-signal command.
            cfg.bypass = 0;
            if solo_r_on_exit {
                cfg.mute_mask = 1 << 0; // Solo R (mute L)
            }
            live.publish(cfg).unwrap();
            live_conv
                .publish(Some(Box::new(bank_same_on_exit)))
                .unwrap();

            let check_frames = taps + 2400;
            let mut after_exit = vec![0.0_f32; check_frames * CHANNELS];
            for block in after_exit.chunks_mut(480 * CHANNELS) {
                proc.process(block).unwrap();
            }
            let peak_l = peak_of_channel(&after_exit, CHANNELS, 0);
            let peak_r = peak_of_channel(&after_exit, CHANNELS, 1);
            assert_eq!(
                peak_l, 0.0,
                "taps={taps} limiter={limiter} la={lookahead_frames} block={block_size} solo_r={solo_r_on_exit}: L replayed stale tone peak={peak_l}"
            );
            assert_eq!(
                peak_r, 0.0,
                "taps={taps} limiter={limiter} la={lookahead_frames} block={block_size} solo_r={solo_r_on_exit}: R leaked peak={peak_r}"
            );
            live_conv.reclaim_retired();
        };

        // 4,801-tap IR, limiter & lookahead off: block-size invariance (480, 96, single 96,000).
        for block_size in [480, 96, BYPASS_FRAMES] {
            run_case(4801, 0, 0, block_size, false);
        }
        // 65,536-tap IR, limiter & lookahead off: 480-frame blocks vs single 96,000-frame call.
        for block_size in [480, BYPASS_FRAMES] {
            run_case(65_536, 0, 0, block_size, false);
        }
        // Control cases: 48-frame lookahead + limiter enabled, plus Soloing R on bypass exit.
        for block_size in [480, BYPASS_FRAMES] {
            run_case(4801, 1, 48, block_size, false);
        }
        run_case(4801, 1, 48, 480, true);
        run_case(4801, 0, 0, 480, true);
    }

    #[test]
    fn bypass_exit_clears_ordinary_program_audio_and_in_progress_ir_swap_without_altering_dry() {
        const CHANNELS: usize = 2;
        const TAPS: usize = 4801;
        const BYPASS_FRAMES: usize = 96_000;

        let mut ir_a = vec![0.0_f32; TAPS];
        ir_a[TAPS - 1] = 1.0;
        let mut ir_b = vec![0.0_f32; TAPS];
        ir_b[TAPS - 1] = -0.5;
        let mut ir_c = vec![0.0_f32; TAPS];
        ir_c[TAPS - 1] = 0.25;

        // 1) Ordinary 0.15 left-channel program audio with 48-frame lookahead + limiter enabled,
        //    followed by silence on bypass entry in 480-frame blocks vs single 96,000-frame call.
        for block_size in [480, BYPASS_FRAMES] {
            let bank = crate::convolution::ConvolverBank::from_impulses(
                &[Some(ir_a.as_slice()), Some(ir_a.as_slice())],
                true,
                0.0,
            )
            .unwrap();
            let bank_exit = crate::convolution::ConvolverBank::from_impulses(
                &[Some(ir_a.as_slice()), Some(ir_a.as_slice())],
                true,
                0.0,
            )
            .unwrap();

            let mut cfg = Config {
                channels: CHANNELS as u32,
                sample_rate: 48_000,
                bypass: 0,
                master: 1.0,
                limiter: 1,
                ceiling: 0.9,
                release_ms: 40.0,
                lookahead_frames: 48,
                ..Config::default()
            };
            let mut proc = Processor::new(cfg).unwrap();
            let live = proc.attach_live_control();
            let live_conv = proc.attach_live_convolution();
            live_conv.publish(Some(Box::new(bank))).unwrap();

            // Feed ordinary 0.15 left-channel program audio to fill the 4,801-tap IR.
            let mut program = vec![0.0_f32; 6000 * CHANNELS];
            for frame in program.chunks_exact_mut(CHANNELS) {
                frame[0] = 0.15;
                frame[1] = 0.0;
            }
            proc.process(&mut program).unwrap();
            let settled_l = program[(6000 - 1) * CHANNELS];
            assert!(
                (settled_l - 0.15).abs() < 1e-3,
                "expected 0.15 settled L output, got {settled_l}"
            );

            // Enter bypass with silence for 96,000 frames.
            cfg.bypass = 1;
            live.publish(cfg).unwrap();
            let mut remaining = BYPASS_FRAMES;
            let mut chunk = vec![0.0_f32; block_size * CHANNELS];
            while remaining > 0 {
                let n = remaining.min(block_size);
                let slice = &mut chunk[..n * CHANNELS];
                slice.fill(0.0);
                proc.process(slice).unwrap();
                remaining -= n;
            }

            // Exit bypass with the same IR on silence: old 0.15 audio must not reappear (including frames 48..=4367).
            cfg.bypass = 0;
            live.publish(cfg).unwrap();
            live_conv.publish(Some(Box::new(bank_exit))).unwrap();
            let mut after_exit = vec![0.0_f32; 7200 * CHANNELS];
            for block in after_exit.chunks_mut(480 * CHANNELS) {
                proc.process(block).unwrap();
            }
            assert_eq!(
                peak_of_channel(&after_exit, CHANNELS, 0),
                0.0,
                "block_size={block_size}: ordinary program audio reappeared on L after bypass exit"
            );
            assert_eq!(
                peak_of_channel(&after_exit, CHANNELS, 1),
                0.0,
                "block_size={block_size}: unexpected R output after bypass exit"
            );
            live_conv.reclaim_retired();
        }

        // 2) In-progress bank swap (IR A -> IR B) with coalesced IR C entering full bypass:
        //    dry program audio during bypass stays bit-exact, conv_prev is retired, and bypass exit is silent.
        let bank_a = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir_a.as_slice()), Some(ir_a.as_slice())],
            true,
            0.0,
        )
        .unwrap();
        let bank_b = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir_b.as_slice()), Some(ir_b.as_slice())],
            true,
            0.0,
        )
        .unwrap();
        let bank_c = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir_c.as_slice()), Some(ir_c.as_slice())],
            true,
            0.0,
        )
        .unwrap();
        let bank_c_fingerprint = bank_c.fingerprint();

        let mut cfg = Config {
            channels: CHANNELS as u32,
            sample_rate: 48_000,
            bypass: 0,
            master: 1.0,
            limiter: 1,
            ceiling: 0.9,
            release_ms: 40.0,
            lookahead_frames: 48,
            ..Config::default()
        };
        let mut proc = Processor::new(cfg).unwrap();
        let live = proc.attach_live_control();
        let live_conv = proc.attach_live_convolution();
        live_conv.publish(Some(Box::new(bank_a))).unwrap();

        let mut program = vec![0.0_f32; 6000 * CHANNELS];
        for frame in program.chunks_exact_mut(CHANNELS) {
            frame[0] = 0.2;
            frame[1] = -0.1;
        }
        proc.process(&mut program).unwrap();

        // Start swap A -> B, advance 64 frames (mid-swap), then coalesce IR C while entering bypass.
        live_conv.publish(Some(Box::new(bank_b))).unwrap();
        let mut mid_swap = vec![0.2_f32; 64 * CHANNELS];
        proc.process(&mut mid_swap).unwrap();
        assert!(proc.conv_xfade_left > 0 && proc.conv_prev.is_some());

        live_conv.publish(Some(Box::new(bank_c))).unwrap();
        cfg.bypass = 1;
        live.publish(cfg).unwrap();

        // Transition into full bypass on silence.
        let mut enter_bypass = vec![0.0_f32; 480 * CHANNELS];
        proc.process(&mut enter_bypass).unwrap();
        assert_eq!(proc.conv_xfade_left, 0);
        assert!(proc.conv_prev.is_none());
        assert_eq!(
            proc.conv.as_ref().map(|b| b.fingerprint()),
            Some(bank_c_fingerprint),
            "coalesced IR C should settle cleanly under full bypass"
        );

        // Dry program samples during full bypass must remain bit-exact.
        let mut dry_prog = vec![0.0_f32; 480 * CHANNELS];
        for (i, frame) in dry_prog.chunks_exact_mut(CHANNELS).enumerate() {
            frame[0] = ((i as f32) * 0.013).sin() * 0.4;
            frame[1] = ((i as f32) * 0.029).cos() * 0.3;
        }
        let expected_dry = dry_prog.clone();
        proc.process(&mut dry_prog).unwrap();
        assert_eq!(
            dry_prog, expected_dry,
            "dry program samples must be bit-exact during full bypass"
        );

        // Flush lookahead pending ring with silence during bypass, then exit bypass: must be silent.
        for _ in 0..4 {
            let mut quiet = vec![0.0_f32; 480 * CHANNELS];
            proc.process(&mut quiet).unwrap();
        }
        cfg.bypass = 0;
        live.publish(cfg).unwrap();
        let mut exit_buf = vec![0.0_f32; 6000 * CHANNELS];
        for block in exit_buf.chunks_mut(480 * CHANNELS) {
            proc.process(block).unwrap();
        }
        assert_eq!(
            peak_of_channel(&exit_buf, CHANNELS, 0),
            0.0,
            "stale in-progress IR swap history leaked on L after bypass exit"
        );
        assert_eq!(
            peak_of_channel(&exit_buf, CHANNELS, 1),
            0.0,
            "stale in-progress IR swap history leaked on R after bypass exit"
        );
        live_conv.reclaim_retired();
    }

    #[test]
    fn short_bypass_transition_is_block_size_invariant_and_preserves_bit_exact_dry() {
        const CHANNELS: usize = 2;
        const TAPS: usize = 4801;
        const SHORT_BYPASS_FRAMES: usize = 1920; // 40 ms at 48 kHz

        let mut ir = vec![0.0_f32; TAPS];
        ir[TAPS - 1] = 1.0;

        // 1) Short 1,920-frame silent bypass after stopping a 1 kHz -20 dBFS left tone with
        //    limiter + 48-frame lookahead enabled: must return 0.0 for 1x1920, 4x480, 2x960, 6x320,
        //    and also when soloing R on exit.
        let run_tone_case = |block_size: usize, solo_r_on_exit: bool| {
            let bank_initial = crate::convolution::ConvolverBank::from_impulses(
                &[Some(ir.as_slice()), Some(ir.as_slice())],
                true,
                0.0,
            )
            .unwrap();
            let bank_exit = crate::convolution::ConvolverBank::from_impulses(
                &[Some(ir.as_slice()), Some(ir.as_slice())],
                true,
                0.0,
            )
            .unwrap();

            let mut cfg = Config {
                channels: CHANNELS as u32,
                sample_rate: 48_000,
                bypass: 0,
                master: 1.0,
                limiter: 1,
                ceiling: 0.9,
                release_ms: 40.0,
                lookahead_frames: 48,
                ..Config::default()
            };
            let mut proc = Processor::new(cfg).unwrap();
            let live = proc.attach_live_control();
            let live_conv = proc.attach_live_convolution();
            let test_ctrl = proc.attach_test_signal_control();
            live_conv.publish(Some(Box::new(bank_initial))).unwrap();

            let mut warm = vec![0.0_f32; 512 * CHANNELS];
            proc.process(&mut warm).unwrap();

            test_ctrl
                .publish(TestSignalConfig {
                    active: 1,
                    waveform: TEST_SIGNAL_WAVEFORM_SINE,
                    channel: 0,
                    frequency_hz: 1000.0,
                    level_dbfs: -20.0,
                    ..TestSignalConfig::default()
                })
                .unwrap();
            let mut active = vec![0.0_f32; (TAPS + 2400) * CHANNELS];
            proc.process(&mut active).unwrap();
            assert!(
                peak_of_channel(&active[(TAPS + 1200) * CHANNELS..], CHANNELS, 0) > 0.08,
                "expected active -20 dBFS tone on L"
            );

            // Publish Stop + bypass and process exactly 1,920 silent frames in `block_size` chunks.
            test_ctrl.publish(TestSignalConfig::default()).unwrap();
            cfg.bypass = 1;
            live.publish(cfg).unwrap();
            let mut remaining = SHORT_BYPASS_FRAMES;
            let mut chunk = vec![0.0_f32; block_size * CHANNELS];
            while remaining > 0 {
                let n = remaining.min(block_size);
                let slice = &mut chunk[..n * CHANNELS];
                slice.fill(0.0);
                proc.process(slice).unwrap();
                remaining -= n;
            }

            // Exit bypass with the same IR and no new test command.
            cfg.bypass = 0;
            if solo_r_on_exit {
                cfg.mute_mask = 1 << 0;
            }
            live.publish(cfg).unwrap();
            live_conv.publish(Some(Box::new(bank_exit))).unwrap();

            let mut after_exit = vec![0.0_f32; (TAPS + 2400) * CHANNELS];
            for block in after_exit.chunks_mut(480 * CHANNELS) {
                proc.process(block).unwrap();
            }
            assert_eq!(
                peak_of_channel(&after_exit, CHANNELS, 0),
                0.0,
                "short bypass (block_size={block_size}, solo_r={solo_r_on_exit}): stale L tone leaked on exit"
            );
            assert_eq!(
                peak_of_channel(&after_exit, CHANNELS, 1),
                0.0,
                "short bypass (block_size={block_size}, solo_r={solo_r_on_exit}): unexpected R output on exit"
            );
            live_conv.reclaim_retired();
        };

        for block_size in [1920, 480, 960, 320] {
            run_tone_case(block_size, false);
        }
        for block_size in [1920, 480] {
            run_tone_case(block_size, true);
        }

        // 2) Short 1,920-frame bypass with ordinary 0.15 left-channel program audio + bit-exact
        //    dry verification once full bypass is reached inside a single call.
        for block_size in [1920, 480, 960, 320] {
            let bank = crate::convolution::ConvolverBank::from_impulses(
                &[Some(ir.as_slice()), Some(ir.as_slice())],
                true,
                0.0,
            )
            .unwrap();
            let bank_exit = crate::convolution::ConvolverBank::from_impulses(
                &[Some(ir.as_slice()), Some(ir.as_slice())],
                true,
                0.0,
            )
            .unwrap();

            let mut cfg = Config {
                channels: CHANNELS as u32,
                sample_rate: 48_000,
                bypass: 0,
                master: 1.0,
                limiter: 1,
                ceiling: 0.9,
                release_ms: 40.0,
                lookahead_frames: 48,
                ..Config::default()
            };
            let mut proc = Processor::new(cfg).unwrap();
            let live = proc.attach_live_control();
            let live_conv = proc.attach_live_convolution();
            live_conv.publish(Some(Box::new(bank))).unwrap();

            let mut program = vec![0.0_f32; 6000 * CHANNELS];
            for frame in program.chunks_exact_mut(CHANNELS) {
                frame[0] = 0.15;
                frame[1] = 0.0;
            }
            proc.process(&mut program).unwrap();
            assert!((program[(6000 - 1) * CHANNELS] - 0.15).abs() < 1e-3);

            // Enter bypass with silence for 1,920 frames.
            cfg.bypass = 1;
            live.publish(cfg).unwrap();
            let mut remaining = SHORT_BYPASS_FRAMES;
            let mut chunk = vec![0.0_f32; block_size * CHANNELS];
            while remaining > 0 {
                let n = remaining.min(block_size);
                let slice = &mut chunk[..n * CHANNELS];
                slice.fill(0.0);
                proc.process(slice).unwrap();
                remaining -= n;
            }

            // Exit bypass with the same IR on silence: old 0.15 program audio must not return.
            cfg.bypass = 0;
            live.publish(cfg).unwrap();
            live_conv.publish(Some(Box::new(bank_exit))).unwrap();
            let mut after_exit = vec![0.0_f32; 7200 * CHANNELS];
            for block in after_exit.chunks_mut(480 * CHANNELS) {
                proc.process(block).unwrap();
            }
            assert_eq!(
                peak_of_channel(&after_exit, CHANNELS, 0),
                0.0,
                "short bypass (block_size={block_size}): old 0.15 program audio reappeared on L"
            );
            assert_eq!(
                peak_of_channel(&after_exit, CHANNELS, 1),
                0.0,
                "short bypass (block_size={block_size}): unexpected R output"
            );
            live_conv.reclaim_retired();
        }

        // 3) Single-call bypass entry with non-zero dry audio (including -0.0):
        //    samples once full bypass is reached (frame >= XFADE_FRAMES) must be bit-exact
        //    and must not be fed into FIR history.
        let bank = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir.as_slice()), Some(ir.as_slice())],
            true,
            0.0,
        )
        .unwrap();
        let mut cfg = Config {
            channels: CHANNELS as u32,
            sample_rate: 48_000,
            bypass: 0,
            master: 1.0,
            limiter: 1,
            ceiling: 0.9,
            release_ms: 40.0,
            lookahead_frames: 48,
            ..Config::default()
        };
        let mut proc = Processor::new(cfg).unwrap();
        let live = proc.attach_live_control();
        let live_conv = proc.attach_live_convolution();
        live_conv.publish(Some(Box::new(bank))).unwrap();

        let mut warm = vec![0.0_f32; 512 * CHANNELS];
        proc.process(&mut warm).unwrap();

        cfg.bypass = 1;
        live.publish(cfg).unwrap();
        let xfade_frames = XFADE_FRAMES as usize;
        let mut single_call = vec![0.0_f32; SHORT_BYPASS_FRAMES * CHANNELS];
        for (i, frame) in single_call.chunks_exact_mut(CHANNELS).enumerate() {
            if i == xfade_frames + 5 {
                frame[0] = -0.0_f32;
                frame[1] = -0.0_f32;
            } else {
                frame[0] = ((i as f32) * 0.017).sin() * 0.35;
                frame[1] = ((i as f32) * 0.031).cos() * 0.25;
            }
        }
        let expected = single_call.clone();
        proc.process(&mut single_call).unwrap();
        for idx in (xfade_frames * CHANNELS)..single_call.len() {
            assert_eq!(
                single_call[idx].to_bits(),
                expected[idx].to_bits(),
                "dry bypass sample at index {idx} was not bit-exact within single transition call"
            );
        }
        // Subsequent full-bypass call must also be bit-exact and leave FIR clean.
        let mut next_dry = vec![0.0_f32; 480 * CHANNELS];
        for (i, frame) in next_dry.chunks_exact_mut(CHANNELS).enumerate() {
            frame[0] = if i == 0 {
                -0.0_f32
            } else {
                ((i as f32) * 0.023).sin() * 0.5
            };
            frame[1] = ((i as f32) * 0.019).cos() * 0.4;
        }
        let expected_next = next_dry.clone();
        proc.process(&mut next_dry).unwrap();
        for idx in 0..next_dry.len() {
            assert_eq!(
                next_dry[idx].to_bits(),
                expected_next[idx].to_bits(),
                "dry bypass sample at index {idx} was not bit-exact in full-bypass fast path"
            );
        }
        assert!(
            !proc.conv_dirty,
            "FIR must not be fed stale audio while full bypass is active"
        );
        live_conv.reclaim_retired();
    }

    #[test]
    fn triple_buffer_send_sync_handoff_and_poison_recovery() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<TripleBuffer<Config>>();
        assert_send_sync::<LiveControl>();
        assert_send_sync::<TestSignalControl>();

        let buf = std::sync::Arc::new(TripleBuffer::new(0_u64));
        let mut front = 0_u8;
        assert_eq!(buf.poll(&mut front), None);

        // Coalesced publishes before poll deliver the latest value.
        buf.publish(11);
        buf.publish(22);
        assert_eq!(buf.poll(&mut front), Some(22));
        assert_eq!(buf.poll(&mut front), None);

        // Poisoning `back` mutex must still allow subsequent publishes to recover.
        let poison_buf = std::sync::Arc::clone(&buf);
        let _ = std::thread::spawn(move || {
            let _guard = poison_buf.back.lock().unwrap();
            panic!("intentional poison");
        })
        .join();
        assert!(buf.back.is_poisoned());
        buf.publish(33);
        assert_eq!(buf.poll(&mut front), Some(33));
        assert_eq!(buf.poll(&mut front), None);
    }

    #[test]
    fn triple_buffer_concurrent_publish_and_poll_no_torn_reads() {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        struct Pair(u64, u64);

        let buf = std::sync::Arc::new(TripleBuffer::new(Pair(0, !0)));
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut handles = Vec::new();
        for tid in 0_u64..4 {
            let b = std::sync::Arc::clone(&buf);
            handles.push(std::thread::spawn(move || {
                for seq in 1_u64..=5_000 {
                    let v = (tid << 32) | seq;
                    b.publish(Pair(v, !v));
                }
            }));
        }

        let consumer_buf = std::sync::Arc::clone(&buf);
        let consumer_done = std::sync::Arc::clone(&done);
        let consumer = std::thread::spawn(move || {
            let mut front = 0_u8;
            let mut observed = 0_u64;
            while !consumer_done.load(std::sync::atomic::Ordering::Acquire) {
                if let Some(Pair(a, b)) = consumer_buf.poll(&mut front) {
                    assert_eq!(a, !b, "torn read detected in TripleBuffer");
                    observed += 1;
                }
            }
            if let Some(Pair(a, b)) = consumer_buf.poll(&mut front) {
                assert_eq!(a, !b, "torn read detected in final TripleBuffer poll");
                observed += 1;
            }
            observed
        });

        for h in handles {
            h.join().unwrap();
        }
        buf.publish(Pair(0xDEAD_BEEF, !0xDEAD_BEEF));
        done.store(true, std::sync::atomic::Ordering::Release);
        let observed = consumer.join().unwrap();
        assert!(observed > 0, "consumer should observe published updates");
    }

    fn make_test_hptf_ir(taps: usize, freq: f32, gain: f32) -> Vec<f32> {
        let mut ir = vec![0.0_f32; taps];
        for (i, slot) in ir.iter_mut().enumerate() {
            let decay = (-(i as f32) / (taps as f32 * 0.25)).exp();
            *slot = ((i as f32 * freq).sin() * 0.04) * decay;
        }
        ir[0] += gain;
        ir
    }

    fn make_test_pcm(frames: usize, channels: usize, phase_offset: usize) -> Vec<f32> {
        let mut buf = vec![0.0_f32; frames * channels];
        for f in 0..frames {
            let idx = (phase_offset + f) as f32;
            for ch in 0..channels {
                let w = 0.017 * (ch as f32 + 1.0);
                buf[f * channels + ch] = (idx * w).sin() * 0.25 + (idx * (w * 2.3)).cos() * 0.1;
            }
        }
        buf
    }

    #[test]
    fn steady_hptf_matches_per_sample_reference_across_tiles_eq_room_conv_and_multichannel() {
        const HPTF_TAPS: usize = 2048;
        const ROOM_TAPS: usize = 1024;
        let hptf_l = make_test_hptf_ir(HPTF_TAPS, 0.13, 0.85);
        let hptf_r = make_test_hptf_ir(HPTF_TAPS, 0.19, 0.78);
        let room_l = make_test_hptf_ir(ROOM_TAPS, 0.07, 0.70);
        let room_r = make_test_hptf_ir(ROOM_TAPS, 0.11, 0.65);

        let block_sizes = [37_usize, 100, 64, 13, 256];

        let verify_case = |label: &str, cfg: Config, with_room_conv: bool| {
            let channels = cfg.channels as usize;
            let mut proc_hptf = Processor::new(cfg).unwrap();
            let mut proc_ref = Processor::new(cfg).unwrap();

            if with_room_conv {
                let mut refs: Vec<Option<&[f32]>> = Vec::with_capacity(channels);
                for ch in 0..channels {
                    refs.push(Some(if ch % 2 == 0 {
                        room_l.as_slice()
                    } else {
                        room_r.as_slice()
                    }));
                }
                let room_a =
                    crate::convolution::ConvolverBank::from_impulses(&refs, true, 0.0).unwrap();
                let room_b =
                    crate::convolution::ConvolverBank::from_impulses(&refs, true, 0.0).unwrap();
                proc_hptf.set_prepared_convolution(Some(Box::new(room_a)));
                proc_ref.set_prepared_convolution(Some(Box::new(room_b)));
            }

            let hptf_bank = crate::convolution::ConvolverBank::from_impulses(
                &[Some(hptf_l.as_slice()), Some(hptf_r.as_slice())],
                true,
                0.0,
            )
            .unwrap();
            let mut ref_hptf = crate::convolution::ConvolverBank::from_impulses(
                &[Some(hptf_l.as_slice()), Some(hptf_r.as_slice())],
                true,
                0.0,
            )
            .unwrap();
            proc_hptf.set_prepared_hptf(Some(Box::new(hptf_bank)));

            let mut phase = 0_usize;
            for &frames in &block_sizes {
                let mut actual = make_test_pcm(frames, channels, phase);
                let mut expected = actual.clone();
                phase += frames;

                proc_hptf.process(&mut actual).unwrap();
                proc_ref.process(&mut expected).unwrap();
                for frame in expected.chunks_exact_mut(channels) {
                    let wl = ref_hptf.process_sample(0, frame[0]);
                    let wr = ref_hptf.process_sample(1, frame[1]);
                    frame[0] = if wl.is_finite() { wl } else { 0.0 };
                    frame[1] = if wr.is_finite() { wr } else { 0.0 };
                }

                for (idx, (&a, &e)) in actual.iter().zip(expected.iter()).enumerate() {
                    assert_eq!(
                        a.to_bits(),
                        e.to_bits(),
                        "{label} (frames={frames}): mismatch at sample {idx} (actual={a}, expected={e})"
                    );
                }
                assert!(
                    proc_hptf.hptf_dirty,
                    "{label} (frames={frames}): expected hptf_dirty to be set"
                );
            }
        };

        // 1) Stereo, bypassed EQ, unity gain, no room conv.
        verify_case(
            "stereo_bypass_eq_unity",
            Config {
                channels: 2,
                sample_rate: 48_000,
                bypass: 0,
                master: 1.0,
                limiter: 0,
                ..Config::default()
            },
            false,
        );

        // 2) Stereo, bypassed EQ, settled non-unity master & per-channel trims.
        let mut trim = [1.0_f64; 32];
        trim[0] = 0.82;
        trim[1] = 1.15;
        verify_case(
            "stereo_bypass_eq_settled_gains",
            Config {
                channels: 2,
                sample_rate: 48_000,
                bypass: 0,
                master: 0.75,
                trim,
                limiter: 0,
                ..Config::default()
            },
            false,
        );

        // 3) Stereo, steady active EQ, no room conv.
        let mut eq_cfg = Config {
            channels: 2,
            sample_rate: 48_000,
            bypass: 0,
            master: 0.9,
            limiter: 0,
            eq_enabled: 1,
            eq_global_count: 1,
            eq_preamp_db: -1.5,
            ..Config::default()
        };
        eq_cfg.eq_global_bands[0] = EqBand {
            enabled: 1,
            filter_type: EQ_FILTER_PK,
            frequency_hz: 1200.0,
            gain_db: 2.5,
            q: 1.4,
        };
        verify_case("stereo_steady_eq", eq_cfg, false);

        // 4) Stereo, active room convolution (steady_conv + steady_hptf), bypassed EQ.
        verify_case(
            "stereo_room_conv_bypass_eq",
            Config {
                channels: 2,
                sample_rate: 48_000,
                bypass: 0,
                master: 1.0,
                limiter: 0,
                ..Config::default()
            },
            true,
        );

        // 5) Stereo, steady active EQ + active room convolution.
        verify_case("stereo_steady_eq_and_room_conv", eq_cfg, true);

        // 6) Multi-channel (6 ch): bypassed EQ, no room conv (ch 0..2 HpTF, ch 2..6 untouched).
        let mut mc_trim = [1.0_f64; 32];
        mc_trim[0] = 0.9;
        mc_trim[1] = 1.05;
        mc_trim[2] = 0.7;
        mc_trim[3] = 0.85;
        verify_case(
            "multichannel_6ch_bypass_eq",
            Config {
                channels: 6,
                sample_rate: 48_000,
                bypass: 0,
                master: 0.85,
                trim: mc_trim,
                limiter: 0,
                ..Config::default()
            },
            false,
        );

        // 7) Multi-channel (6 ch): steady EQ + active room conv (ch 0..2 room+HpTF, ch 2..6 room only).
        let mut mc_eq_cfg = eq_cfg;
        mc_eq_cfg.channels = 6;
        verify_case("multichannel_6ch_steady_eq_and_room_conv", mc_eq_cfg, true);
    }

    #[test]
    fn hptf_gate_fades_fall_back_to_per_sample_and_reset_history_at_zero() {
        const CHANNELS: usize = 2;
        const TAPS: usize = 1024;
        // Delayed impulse at tap 512 makes stale FDL replay immediately obvious.
        let mut ir = vec![0.0_f32; TAPS];
        ir[0] = 0.5;
        ir[512] = 0.4;

        let cfg = Config {
            channels: CHANNELS as u32,
            sample_rate: 48_000,
            bypass: 0,
            master: 1.0,
            limiter: 0,
            ..Config::default()
        };
        let mut proc = Processor::new(cfg).unwrap();
        let hptf = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir.as_slice()), Some(ir.as_slice())],
            true,
            0.0,
        )
        .unwrap();
        let mut ref_bank = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir.as_slice()), Some(ir.as_slice())],
            true,
            0.0,
        )
        .unwrap();
        proc.set_prepared_hptf(Some(Box::new(hptf)));

        // 1) Steady active block (hits steady_hptf), populates FDL history.
        let mut steady_buf = make_test_pcm(100, CHANNELS, 0);
        let steady_in = steady_buf.clone();
        proc.process(&mut steady_buf).unwrap();
        for (f, frame) in steady_in.chunks_exact(CHANNELS).enumerate() {
            let wl = ref_bank.process_sample(0, frame[0]);
            let wr = ref_bank.process_sample(1, frame[1]);
            assert_eq!(steady_buf[f * 2].to_bits(), wl.to_bits());
            assert_eq!(steady_buf[f * 2 + 1].to_bits(), wr.to_bits());
        }

        // 2) Partial constant gate [0.5, 0.5] must fall back to per-sample blending.
        proc.set_hptf_gate([0.5, 0.5]);
        let mut half_buf = make_test_pcm(73, CHANNELS, 100);
        let half_in = half_buf.clone();
        proc.process(&mut half_buf).unwrap();
        for (f, frame) in half_in.chunks_exact(CHANNELS).enumerate() {
            let wl = ref_bank.process_sample(0, frame[0]);
            let wr = ref_bank.process_sample(1, frame[1]);
            let exp_l = frame[0].mul_add(0.5, wl * 0.5);
            let exp_r = frame[1].mul_add(0.5, wr * 0.5);
            assert_eq!(half_buf[f * 2].to_bits(), exp_l.to_bits());
            assert_eq!(half_buf[f * 2 + 1].to_bits(), exp_r.to_bits());
        }

        // 3) Gate ramp [1.0, 0.0] over 64 frames: sample-accurate linear fade to dry.
        proc.set_hptf_gate([1.0, 0.0]);
        let mut fade_buf = make_test_pcm(64, CHANNELS, 200);
        let fade_in = fade_buf.clone();
        proc.process(&mut fade_buf).unwrap();
        for (f, frame) in fade_in.chunks_exact(CHANNELS).enumerate() {
            let t = (f + 1) as f32 / 64.0;
            let gate = 1.0_f32 + (0.0_f32 - 1.0_f32) * t;
            let mix = gate.clamp(0.0, 1.0);
            if mix == 0.0 {
                ref_bank.reset();
                assert_eq!(fade_buf[f * 2].to_bits(), frame[0].to_bits());
                assert_eq!(fade_buf[f * 2 + 1].to_bits(), frame[1].to_bits());
            } else {
                let wl = ref_bank.process_sample(0, frame[0]);
                let wr = ref_bank.process_sample(1, frame[1]);
                let exp_l = frame[0].mul_add(1.0 - mix, wl * mix);
                let exp_r = frame[1].mul_add(1.0 - mix, wr * mix);
                assert_eq!(fade_buf[f * 2].to_bits(), exp_l.to_bits());
                assert_eq!(fade_buf[f * 2 + 1].to_bits(), exp_r.to_bits());
            }
        }
        // Final sample of [1.0, 0.0] reached mix == 0.0 and cleared history.
        assert!(
            !proc.hptf_dirty,
            "gate reaching 0.0 must clear hptf_dirty and reset FDL history"
        );

        // 4) Reopen gate to [1.0, 1.0] with silence: no stale delayed impulse from tap 512 may appear.
        proc.set_hptf_gate([1.0, 1.0]);
        let mut silence = vec![0.0_f32; 700 * CHANNELS];
        proc.process(&mut silence).unwrap();
        assert_eq!(
            peak_of_channel(&silence, CHANNELS, 0),
            0.0,
            "stale L HpTF history leaked after gate=0 reset"
        );
        assert_eq!(
            peak_of_channel(&silence, CHANNELS, 1),
            0.0,
            "stale R HpTF history leaked after gate=0 reset"
        );
    }

    #[test]
    fn live_hptf_snapshot_crossfade_and_retirement_transitions() {
        const CHANNELS: usize = 2;
        const TAPS: usize = 1024;
        let ir_a = make_test_hptf_ir(TAPS, 0.11, 0.9);
        let ir_b = make_test_hptf_ir(TAPS, 0.23, 0.6);

        let cfg = Config {
            channels: CHANNELS as u32,
            sample_rate: 48_000,
            bypass: 0,
            master: 1.0,
            limiter: 0,
            ..Config::default()
        };
        let mut proc = Processor::new(cfg).unwrap();
        let live_hptf = proc.attach_live_hptf();

        // 1) Publish initial snapshot A and ramp into steady state.
        let bank_a = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir_a.as_slice()), Some(ir_a.as_slice())],
            true,
            0.0,
        )
        .unwrap();
        live_hptf.publish(Some(Box::new(bank_a))).unwrap();

        let mut ramp_in = make_test_pcm(XFADE_FRAMES as usize + 64, CHANNELS, 0);
        proc.process(&mut ramp_in).unwrap();
        assert_eq!(proc.hptf_mix, 1.0);
        assert_eq!(proc.target_hptf_mix, 1.0);
        assert_eq!(proc.hptf_xfade_left, 0);
        assert!(!proc.hptf_pending_retire);

        // 2) Publish snapshot B while A is active: triggers XFADE_FRAMES crossfade.
        let bank_b = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir_b.as_slice()), Some(ir_b.as_slice())],
            true,
            0.0,
        )
        .unwrap();
        let mut ref_b = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir_b.as_slice()), Some(ir_b.as_slice())],
            true,
            0.0,
        )
        .unwrap();
        live_hptf.publish(Some(Box::new(bank_b))).unwrap();

        // Process across the full crossfade window with a constant DC signal to verify smooth transition.
        let xfade_len = XFADE_FRAMES as usize;
        let mut xfade_buf = vec![0.4_f32; xfade_len * CHANNELS];
        proc.process(&mut xfade_buf).unwrap();
        for (f, frame) in xfade_buf.chunks_exact(CHANNELS).enumerate() {
            let _ = ref_b.process_sample(0, 0.4);
            let _ = ref_b.process_sample(1, 0.4);
            assert!(
                frame[0].is_finite() && frame[1].is_finite(),
                "non-finite output during HpTF snapshot crossfade at frame {f}"
            );
            assert!(
                frame[0].abs() > 0.05,
                "unexpected dry dip during HpTF snapshot crossfade at frame {f}: {}",
                frame[0]
            );
        }
        assert_eq!(proc.hptf_xfade_left, 0);
        assert!(
            proc.hptf_prev.is_none(),
            "previous HpTF bank must be retired once crossfade completes"
        );
        live_hptf.reclaim_retired();

        // 3) Steady-state block after crossfade must use steady_hptf and match ref_b bit-for-bit.
        let mut post_xfade = make_test_pcm(100, CHANNELS, 500);
        let post_in = post_xfade.clone();
        proc.process(&mut post_xfade).unwrap();
        for (f, frame) in post_in.chunks_exact(CHANNELS).enumerate() {
            let wl = ref_b.process_sample(0, frame[0]);
            let wr = ref_b.process_sample(1, frame[1]);
            assert_eq!(post_xfade[f * 2].to_bits(), wl.to_bits());
            assert_eq!(post_xfade[f * 2 + 1].to_bits(), wr.to_bits());
        }

        // 4) Publish None to ramp down and retire bank B.
        live_hptf.publish(None).unwrap();
        let mut half_retire = make_test_pcm(xfade_len / 2, CHANNELS, 700);
        proc.process(&mut half_retire).unwrap();
        assert!(
            proc.hptf_pending_retire,
            "hptf_pending_retire should remain set mid-fadeout"
        );
        assert!(proc.hptf_mix > 0.0 && proc.hptf_mix < 1.0);

        let mut finish_retire = make_test_pcm(xfade_len, CHANNELS, 900);
        proc.process(&mut finish_retire).unwrap();
        assert_eq!(proc.hptf_mix, 0.0);
        assert!(!proc.hptf_pending_retire);
        assert!(!proc.hptf_dirty);
        assert!(
            proc.hptf_conv.is_none(),
            "active HpTF bank must be retired after fade-out completes"
        );
        live_hptf.reclaim_retired();

        // 5) Subsequent block after retirement must be bit-exact dry.
        let mut dry_after = make_test_pcm(100, CHANNELS, 1200);
        let dry_expected = dry_after.clone();
        proc.process(&mut dry_after).unwrap();
        for (idx, (&a, &e)) in dry_after.iter().zip(dry_expected.iter()).enumerate() {
            assert_eq!(
                a.to_bits(),
                e.to_bits(),
                "sample {idx} after HpTF retirement was not bit-exact dry"
            );
        }
    }

    #[test]
    fn hptf_unsettled_gain_ramp_falls_back_to_per_sample_then_resumes_steady_tile() {
        const CHANNELS: usize = 2;
        const TAPS: usize = 512;
        let ir_l = make_test_hptf_ir(TAPS, 0.13, 0.85);
        let ir_r = make_test_hptf_ir(TAPS, 0.19, 0.78);

        let mut cfg = Config {
            channels: CHANNELS as u32,
            sample_rate: 48_000,
            bypass: 0,
            master: 1.0,
            limiter: 0,
            ..Config::default()
        };
        let mut proc_hptf = Processor::new(cfg).unwrap();
        let mut proc_ref = Processor::new(cfg).unwrap();
        let live_hptf_cfg = proc_hptf.attach_live_control();
        let live_ref_cfg = proc_ref.attach_live_control();

        let hptf_bank = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir_l.as_slice()), Some(ir_r.as_slice())],
            true,
            0.0,
        )
        .unwrap();
        let mut ref_hptf = crate::convolution::ConvolverBank::from_impulses(
            &[Some(ir_l.as_slice()), Some(ir_r.as_slice())],
            true,
            0.0,
        )
        .unwrap();
        proc_hptf.set_prepared_hptf(Some(Box::new(hptf_bank)));

        // Trigger a master gain ramp while EQ is bypassed and HpTF is active.
        cfg.master = 0.5;
        live_hptf_cfg.publish(cfg).unwrap();
        live_ref_cfg.publish(cfg).unwrap();

        for (step, &frames) in [37_usize, 100, XFADE_FRAMES as usize, 100]
            .iter()
            .enumerate()
        {
            let mut actual = make_test_pcm(frames, CHANNELS, step * 200);
            let mut expected = actual.clone();
            proc_hptf.process(&mut actual).unwrap();
            proc_ref.process(&mut expected).unwrap();
            for frame in expected.chunks_exact_mut(CHANNELS) {
                frame[0] = ref_hptf.process_sample(0, frame[0]);
                frame[1] = ref_hptf.process_sample(1, frame[1]);
            }
            for (idx, (&a, &e)) in actual.iter().zip(expected.iter()).enumerate() {
                assert_eq!(
                    a.to_bits(),
                    e.to_bits(),
                    "gain ramp step {step} (frames={frames}): mismatch at sample {idx}"
                );
            }
        }
    }
}
