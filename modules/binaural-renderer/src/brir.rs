//! Multichannel measured BRIR loader, conditioner, and 64/512/4096 NUPOLS engine.
//!
//! Control-thread preparation handles:
//! - Impulcifer 32-bit float (and 16/24/32-bit PCM) multichannel WAV import (2..=32 channels).
//! - 4D SOFA `SingleRoomMIMOSRIR` (including `"shoebox"`, `"dae"`, `"reverberant"`) and
//!   `MultiSpeakerBRIR` import via `crate::sofa::RoomProfile`.
//! - Noise-floor-aware onset detection with weak-direct-arrival preservation and half-Hann fades.
//! - Downward-only Lundeby noise-floor and RT60 decay trimming (`BrirConfig.decay_trim_s`).
//! - Shared-matrix RMS/energy auto-normalization with finiteness and headroom checks.
//! - `realfft`-based 3-tier NUPOLS planning (64 / 512 / 4096 sample partitions) with amortized
//!   tail execution so 480-frame callbacks avoid partition-boundary CPU spikes.
//!
//! The audio-thread `MeasuredRoom` methods perform zero heap allocations, zero deallocations,
//! zero blocking locks, zero file I/O, and zero panics.

use crate::{
    BedChannel, BinauralError, HeadPose, SAMPLE_RATE_HZ,
    mixer::{FADE, ROOM_OUTPUT_LIMIT},
    profile_file::{MAX_PROFILE_BYTES, ProfileKind},
    room::MeasuredRoom,
    sofa::{RoomProfile, resample::Converter},
};
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex, num_complex::Complex32};
use std::f64::consts::{FRAC_PI_2, LN_10, PI};
use std::sync::Arc;

/// Number of directional bed channels routed into Mode 3 measured rooms (8.1.4.4 minus LFE).
pub const ROOM_CHANNELS: usize = 16;

/// Canonical 16 directional bed channels matching `BedChannel::BED_8144` excluding `LowFrequency`.
pub const ROOM_BED_CHANNELS: [BedChannel; ROOM_CHANNELS] = [
    BedChannel::FrontLeft,
    BedChannel::FrontRight,
    BedChannel::FrontCenter,
    BedChannel::SideLeft,
    BedChannel::SideRight,
    BedChannel::BackLeft,
    BedChannel::BackRight,
    BedChannel::TopFrontLeft,
    BedChannel::TopFrontRight,
    BedChannel::TopBackLeft,
    BedChannel::TopBackRight,
    BedChannel::BottomFrontLeft,
    BedChannel::BottomFrontRight,
    BedChannel::BottomBackLeft,
    BedChannel::BottomBackRight,
    BedChannel::BackCenter,
];

/// Map a directional bed channel to its index in `ROOM_BED_CHANNELS`.
/// Returns `None` for `LowFrequency` (always bypassed) and extended PCM beds (projected by angle).
#[inline]
pub fn bed_to_room_index(channel: BedChannel) -> Option<usize> {
    match channel {
        BedChannel::FrontLeft => Some(0),
        BedChannel::FrontRight => Some(1),
        BedChannel::FrontCenter => Some(2),
        BedChannel::SideLeft => Some(3),
        BedChannel::SideRight => Some(4),
        BedChannel::BackLeft => Some(5),
        BedChannel::BackRight => Some(6),
        BedChannel::TopFrontLeft => Some(7),
        BedChannel::TopFrontRight => Some(8),
        BedChannel::TopBackLeft => Some(9),
        BedChannel::TopBackRight => Some(10),
        BedChannel::BottomFrontLeft => Some(11),
        BedChannel::BottomFrontRight => Some(12),
        BedChannel::BottomBackLeft => Some(13),
        BedChannel::BottomBackRight => Some(14),
        BedChannel::BackCenter => Some(15),
        _ => None,
    }
}

/// Normalize a 3D direction vector. Falls back to world front `[0, 0, -1]` for zero vectors.
#[inline]
fn unit_dir(v: [f64; 3]) -> [f64; 3] {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if n > 1e-12 && n.is_finite() {
        [v[0] / n, v[1] / n, v[2] / n]
    } else {
        [0.0, 0.0, -1.0]
    }
}

/// Project a world/head direction (Windows axes `[right, up, back]`) onto up to 3 nearest
/// virtual speakers with power-normalized non-negative weights (`sum(w^2) == 1`).
/// Exact speaker matches return a single weight `1.0` so directional beds stay isolated.
pub fn project_direction_weights(
    dir_win: [f64; 3],
    speaker_dirs: &[[f64; 3]],
    out: &mut [(usize, f32); 3],
) -> usize {
    if speaker_dirs.is_empty() {
        return 0;
    }
    let d = unit_dir(dir_win);
    let mut best = [(usize::MAX, -2.0_f64); 3];
    for (idx, &sp) in speaker_dirs.iter().enumerate() {
        let dot = (d[0] * sp[0] + d[1] * sp[1] + d[2] * sp[2]).clamp(-1.0, 1.0);
        if dot >= 1.0 - 1e-6 {
            out[0] = (idx, 1.0);
            return 1;
        }
        if dot > best[0].1 {
            best[2] = best[1];
            best[1] = best[0];
            best[0] = (idx, dot);
        } else if dot > best[1].1 {
            best[2] = best[1];
            best[1] = (idx, dot);
        } else if dot > best[2].1 {
            best[2] = (idx, dot);
        }
    }
    let mut count = 0usize;
    let mut raw = [0.0_f64; 3];
    for &(idx, dot) in &best {
        if idx == usize::MAX {
            continue;
        }
        // Smooth inverse-angular affinity with narrow lobe so nearby speakers dominate.
        let angle = dot.acos();
        let w = 1.0 / (angle * angle + 1e-4);
        out[count] = (idx, 0.0);
        raw[count] = w;
        count += 1;
    }
    let norm = raw[..count].iter().map(|w| w * w).sum::<f64>().sqrt();
    if norm > 0.0 && norm.is_finite() {
        for i in 0..count {
            out[i].1 = (raw[i] / norm) as f32;
        }
    } else if count > 0 {
        out[0].1 = 1.0;
        return 1;
    }
    count
}

/// Default canonical directions for the 16 directional room bed channels.
pub fn room_bed_directions() -> [[f64; 3]; ROOM_CHANNELS] {
    std::array::from_fn(|i| unit_dir(ROOM_BED_CHANNELS[i].direction()))
}

// ============================================================================
// Onset detection, half-Hann fading, Lundeby RT60 estimation, normalization
// ============================================================================

/// Result of Lundeby (1995) noise-floor and RT60 decay estimation.
#[derive(Clone, Copy, Debug)]
pub struct LundebyEstimate {
    pub rt60_s: f64,
    pub crossover_s: f64,
    pub noise_floor_db: f64,
}

/// Diagnostics produced when preparing a measured room matrix.
#[derive(Clone, Copy, Debug)]
pub struct BrirPreparationInfo {
    pub speakers: usize,
    pub orientations: usize,
    pub raw_frames: usize,
    pub trimmed_frames: usize,
    pub detected_onset: usize,
    pub normalization_gain: f64,
    pub lundeby: Option<LundebyEstimate>,
}

/// Detect the earliest credible onset for a single impulse response by combining:
/// 1. The per-channel -50 dB peak candidate (`peak * 10^(-2.5)`).
/// 2. Noise-floor estimation from leading silence and tail energy.
/// 3. Weak-direct-arrival preservation when a clean arrival precedes a stronger reflection.
/// 4. Conservative fallback to sample 0 when leading silence is absent or ambiguous.
pub fn detect_channel_onset(ir: &[f32]) -> Option<usize> {
    if ir.is_empty() {
        return None;
    }
    let mut peak = 0.0_f32;
    let mut peak_idx = 0usize;
    for (i, &s) in ir.iter().enumerate() {
        let a = s.abs();
        if a > peak {
            peak = a;
            peak_idx = i;
        }
    }
    if !peak.is_finite() || peak <= 1e-20 {
        return None;
    }

    let peak_thresh = peak * 10.0_f32.powf(-2.5); // -50 dB relative to channel peak
    let peak_candidate = ir
        .iter()
        .position(|s| s.abs() > peak_thresh)
        .unwrap_or(peak_idx);
    if peak_candidate == 0 {
        return Some(0);
    }

    // Estimate noise floor from quietest 16-sample window before peak_candidate
    // (so a weak direct arrival inside [0..peak_candidate] does not inflate it)
    // and from the final 10% tail.
    let mut leading_noise_rms = f64::INFINITY;
    if peak_candidate >= 16 {
        for w in ir[..peak_candidate].as_chunks::<16>().0 {
            let rms = (w.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>() / 16.0).sqrt();
            if rms < leading_noise_rms {
                leading_noise_rms = rms;
            }
        }
    } else {
        let rms = (ir[..peak_candidate]
            .iter()
            .map(|&x| f64::from(x) * f64::from(x))
            .sum::<f64>()
            / peak_candidate as f64)
            .sqrt();
        leading_noise_rms = rms;
    }

    let tail_start = ir.len() - (ir.len() / 10).max(16).min(ir.len());
    let tail_slice = &ir[tail_start..];
    let tail_noise_rms = (tail_slice
        .iter()
        .map(|&x| f64::from(x) * f64::from(x))
        .sum::<f64>()
        / tail_slice.len() as f64)
        .sqrt();

    // Also measure initial leading RMS at sample 0..min(32, peak_candidate) to check
    // whether there is genuine leading silence at the very start of the recording.
    let start_len = peak_candidate.min(32);
    let start_rms = (ir[..start_len]
        .iter()
        .map(|&x| f64::from(x) * f64::from(x))
        .sum::<f64>()
        / start_len as f64)
        .sqrt();

    let noise_rms = leading_noise_rms
        .min(tail_noise_rms)
        .max(f64::from(peak) * 1e-7);

    // If the very beginning is already significantly above the estimated noise floor
    // (e.g., an onset right at sample 0 or ambiguous noisy front), keep sample 0.
    if start_rms > 6.0 * noise_rms && start_rms > f64::from(peak) * 1e-4 {
        return Some(0);
    }

    // If noise floor is too high relative to peak (-20 dB SNR or worse), onset is uncertain.
    if 6.0 * noise_rms >= f64::from(peak) * 0.1 {
        return Some(0);
    }

    // Credible arrival threshold: above noise floor AND above -60 dB (weak direct) or -50 dB.
    let weak_direct_thresh = (6.0 * noise_rms).max(f64::from(peak) * 1e-3); // -60 dB floor
    let credible_thresh = f64::from(peak_thresh).max(6.0 * noise_rms);

    // Check if there is a credible weak direct arrival BEFORE peak_candidate.
    // Require either a sample clearly above weak_direct_thresh (when noise floor is very low)
    // or above credible_thresh.
    let mut onset = peak_candidate;
    if noise_rms < f64::from(peak) * 1e-4
        && let Some(weak_idx) = ir[..peak_candidate]
            .iter()
            .position(|&s| f64::from(s.abs()) > weak_direct_thresh)
    {
        onset = onset.min(weak_idx);
    }

    // Verify that onset is actually above the noise floor; if noise floor exceeded -50 dB,
    // advance to the first sample exceeding credible_thresh (but never past peak_idx).
    if f64::from(ir[onset].abs()) < credible_thresh && noise_rms >= f64::from(peak) * 1e-4 {
        if let Some(idx) = ir[onset..=peak_idx]
            .iter()
            .position(|&s| f64::from(s.abs()) > credible_thresh)
        {
            onset += idx;
        } else {
            return Some(0);
        }
    }

    Some(onset)
}

/// Choose one earliest credible onset across all active channels in a BRIR matrix.
pub fn detect_matrix_onset(channels: &[Vec<f32>]) -> usize {
    channels
        .iter()
        .filter_map(|ch| detect_channel_onset(ch))
        .min()
        .unwrap_or(0)
}

/// Trim leading silence before `onset` (keeping a short lead guard for a half-Hann fade-in
/// strictly BEFORE `onset` so the direct peak is never attenuated) and apply a half-Hann
/// fade-out at the tail end.
/// Returns the new onset index inside the trimmed buffer.
fn trim_leading_and_fade(channels: &mut [Vec<f32>], onset: usize) -> usize {
    let lead_guard = onset.min(16);
    let trim = onset.saturating_sub(lead_guard);
    for ch in channels.iter_mut() {
        if trim > 0 && trim < ch.len() {
            ch.drain(..trim);
        }
        // Half-Hann fade-in strictly over [0..lead_guard] (ends at 1.0 BEFORE index `lead_guard`,
        // which is the earliest credible onset, so the direct arrival and peak are untouched).
        if lead_guard > 1 && ch.len() > lead_guard {
            for (i, s) in ch[..lead_guard].iter_mut().enumerate() {
                let w = 0.5 * (1.0 - (PI * i as f64 / lead_guard as f64).cos());
                *s *= w as f32;
            }
        }
        apply_tail_half_hann(ch, lead_guard);
    }
    lead_guard
}

fn apply_tail_half_hann(ch: &mut [f32], protect_until: usize) {
    let len = ch.len();
    if len <= 2 {
        return;
    }
    let peak_idx = ch
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .map_or(0, |(i, _)| i);
    let protected = protect_until.max(peak_idx + 1);
    let available = len.saturating_sub(protected);
    let fade_len = (len / 20).clamp(16, 480).min(available);
    if fade_len >= 2 {
        let start = len - fade_len;
        for (i, s) in ch[start..].iter_mut().enumerate() {
            let w = 0.5 * (1.0 + (PI * (i + 1) as f64 / fade_len as f64).cos());
            *s *= w as f32;
        }
    }
}

/// Iterative Lundeby (1995) noise-floor and RT60 estimator on an energy curve `e[n]`
/// starting from the room onset.
pub fn estimate_lundeby_from_energy(energy: &[f64], sample_rate: u32) -> Option<LundebyEstimate> {
    let fs = f64::from(sample_rate);
    if energy.len() < 128 || fs <= 0.0 {
        return None;
    }
    let total_e: f64 = energy.iter().sum();
    if !total_e.is_finite() || total_e <= 1e-30 {
        return None;
    }

    // Step 1: initial noise floor from last 10% of the response.
    let tail_len = (energy.len() / 10).max(32).min(energy.len());
    let mut noise_energy =
        (energy[energy.len() - tail_len..].iter().sum::<f64>() / tail_len as f64).max(1e-30);
    let mut noise_db = 10.0 * noise_energy.log10();

    // Frame size ~20 ms (or shorter for brief IRs).
    let mut frame_len = ((0.020 * fs) as usize)
        .min((energy.len() / 8).max(8))
        .max(8);

    let mut rt60_s = 0.0_f64;
    let mut crossover_s = energy.len() as f64 / fs;

    for _iter in 0..6 {
        let n_frames = energy.len() / frame_len;
        if n_frames < 4 {
            break;
        }
        let mut frame_db = Vec::with_capacity(n_frames);
        let mut peak_db = f64::NEG_INFINITY;
        let mut peak_frame = 0usize;
        for f in 0..n_frames {
            let slice = &energy[f * frame_len..(f + 1) * frame_len];
            let mean = (slice.iter().sum::<f64>() / frame_len as f64).max(1e-30);
            let db = 10.0 * mean.log10();
            if db > peak_db {
                peak_db = db;
                peak_frame = f;
            }
            frame_db.push(db);
        }

        // Dynamic range above noise floor must be at least 10 dB to estimate a valid slope.
        let hi_db = peak_db - 2.0;
        let lo_db = noise_db + 10.0;
        if hi_db <= lo_db + 3.0 {
            // Try a narrower 5 dB margin if SNR is modest.
            let lo_alt = noise_db + 5.0;
            if hi_db <= lo_alt + 3.0 {
                return None;
            }
        }
        let fit_lo = (noise_db + 10.0).min(hi_db - 3.0);

        // Collect contiguous decay frames from peak_frame until dropping below fit_lo.
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for (f, &db) in frame_db.iter().enumerate().skip(peak_frame) {
            if f > peak_frame && db < fit_lo {
                break;
            }
            if db <= hi_db || f == peak_frame {
                let t = (f as f64 + 0.5) * frame_len as f64 / fs;
                xs.push(t);
                ys.push(db);
            }
        }
        if xs.len() < 2 {
            // Fallback: use all frames from peak_frame down to where db > noise_db + 3 dB.
            xs.clear();
            ys.clear();
            for (f, &db) in frame_db.iter().enumerate().skip(peak_frame) {
                if f > peak_frame && db < noise_db + 3.0 {
                    break;
                }
                xs.push((f as f64 + 0.5) * frame_len as f64 / fs);
                ys.push(db);
            }
            if xs.len() < 2 {
                return None;
            }
        }

        // Ordinary least squares linear regression: db(t) = intercept + slope * t
        let n = xs.len() as f64;
        let mean_x = xs.iter().sum::<f64>() / n;
        let mean_y = ys.iter().sum::<f64>() / n;
        let mut num = 0.0_f64;
        let mut den = 0.0_f64;
        for (&x, &y) in xs.iter().zip(&ys) {
            let dx = x - mean_x;
            num += dx * (y - mean_y);
            den += dx * dx;
        }
        if den <= 1e-18 || num >= -1e-6 {
            return None;
        }
        let slope = num / den; // dB / s (negative)
        let intercept = mean_y - slope * mean_x;
        let new_rt60 = -60.0 / slope;
        let new_cross = ((noise_db - intercept) / slope).clamp(0.0, energy.len() as f64 / fs);

        let converged = (new_cross - crossover_s).abs() * fs < frame_len as f64;
        rt60_s = new_rt60;
        crossover_s = new_cross;

        // Re-estimate noise floor after crossover + 5 dB safety decay.
        let safety_s = (5.0 / (-slope)).max(0.01);
        let noise_start =
            (((crossover_s + safety_s) * fs) as usize).min(energy.len().saturating_sub(tail_len));
        let noise_slice = &energy[noise_start..];
        if !noise_slice.is_empty() {
            noise_energy = (noise_slice.iter().sum::<f64>() / noise_slice.len() as f64).max(1e-30);
            noise_db = 10.0 * noise_energy.log10();
        }

        // Adapt frame length to ~5 frames per 10 dB decay (clamped to 10..50 ms).
        let target_frame_s = (rt60_s / 30.0).clamp(0.005, 0.050);
        frame_len = ((target_frame_s * fs) as usize)
            .min((energy.len() / 8).max(8))
            .max(8);

        if converged {
            break;
        }
    }

    if rt60_s.is_finite() && rt60_s > 0.0 {
        Some(LundebyEstimate {
            rt60_s,
            crossover_s,
            noise_floor_db: noise_db,
        })
    } else {
        None
    }
}

/// Apply downward-only Lundeby decay trimming (`BrirConfig.decay_trim_s`).
/// Never boosts or extends a tail into the noise floor.
pub fn apply_lundeby_decay_trim(
    channels: &mut [Vec<f32>],
    onset: usize,
    decay_trim_s: Option<f32>,
    sample_rate: u32,
) -> Option<LundebyEstimate> {
    let max_len = channels.iter().map(Vec::len).max().unwrap_or(0);
    if max_len <= onset + 16 {
        return None;
    }

    // Combined matrix energy curve from onset onwards.
    let tail_len = max_len - onset;
    let mut combined_energy = vec![0.0_f64; tail_len];
    for ch in channels.iter() {
        for (dst, &s) in combined_energy.iter_mut().zip(ch.iter().skip(onset)) {
            *dst += f64::from(s) * f64::from(s);
        }
    }
    let estimate = estimate_lundeby_from_energy(&combined_energy, sample_rate);

    let Some(target_s_f32) = decay_trim_s else {
        return estimate;
    };
    let target_s = f64::from(target_s_f32);
    if !target_s.is_finite() || target_s < 0.0 {
        return estimate;
    }

    let fs = f64::from(sample_rate);
    // Downward-only rule: only shorten decay, never extend into the noise floor.
    if target_s == 0.0 {
        // Minimal direct window + short fade.
        let keep = (onset + 64).min(max_len);
        for ch in channels.iter_mut() {
            ch.truncate(keep);
            apply_tail_half_hann(ch, onset);
        }
        return estimate;
    }

    let natural_rt60 = match estimate {
        Some(est) => est.rt60_s,
        None => {
            // If Lundeby couldn't fit (e.g., very short synthetic IR), estimate upper bound
            // from duration; only shorten if target_s is strictly shorter than remaining tail.
            let rem_s = tail_len as f64 / fs;
            if target_s >= rem_s {
                return None;
            }
            rem_s
        }
    };

    if target_s >= natural_rt60 {
        // Requested decay time is >= natural RT60: do NOT extend or amplify into the noise floor!
        return estimate;
    }

    // Additional exponential damping rate (amplitude):
    // exp(-alpha * RT60) = 10^-3  =>  alpha = 3 * ln(10) / RT60.
    let alpha_orig = 3.0 * LN_10 / natural_rt60;
    let alpha_target = 3.0 * LN_10 / target_s;
    let delta_alpha = (alpha_target - alpha_orig).max(0.0);

    // Truncate at min(original_len, onset + min(t_cross, 1.15 * target_s)) so we never
    // retain tail samples beyond the Lundeby noise crossover or -69 dB target decay.
    let cross_samples = estimate.map_or(tail_len, |e| (e.crossover_s * fs).ceil() as usize);
    let target_samples = ((1.15 * target_s * fs).ceil() as usize).max(64);
    let new_len = (onset + cross_samples.min(target_samples)).min(max_len);

    for ch in channels.iter_mut() {
        if ch.len() > new_len {
            ch.truncate(new_len);
        }
        for (idx, s) in ch.iter_mut().enumerate().skip(onset + 1) {
            let t = (idx - onset) as f64 / fs;
            let env = (-delta_alpha * t).exp(); // strictly in (0, 1]
            *s *= env as f32;
        }
        apply_tail_half_hann(ch, onset);
    }

    estimate
}

/// Shared-matrix RMS/energy auto-normalization with finiteness and headroom checks.
/// Replaces the hard `MAX_CONVOLUTION_L1_NORM = 32.0` rejection for Mode 3 measured rooms.
pub fn normalize_room_matrix(
    channels: &mut [Vec<f32>],
    speakers: usize,
) -> Result<f64, BinauralError> {
    if speakers == 0 || channels.len() != speakers * 2 {
        return Err(BinauralError::BrirLoadFailed(
            "Invalid BRIR channel count".into(),
        ));
    }
    let mut total_energy = 0.0_f64;
    let mut ear_l1 = [0.0_f64; 2];
    for (idx, ch) in channels.iter().enumerate() {
        let ear = idx & 1;
        for &s in ch {
            if !s.is_finite() {
                return Err(BinauralError::BrirLoadFailed(
                    "Non-finite sample in BRIR".into(),
                ));
            }
            let v = f64::from(s);
            total_energy += v * v;
            ear_l1[ear] += v.abs();
        }
    }
    if !total_energy.is_finite() || total_energy <= 1e-20 {
        return Err(BinauralError::BrirLoadFailed(
            "Silent or non-finite BRIR response".into(),
        ));
    }
    // Target energy per speaker across both ears = 1.0 (matches stereo target 2.0 for 2 speakers).
    // Attenuate hot/reverberant tails to unit mean speaker energy without boosting quiet raw matrices
    // (when equal_loudness_match is enabled, mixer::calibrate handles up to +6 dB boost).
    let scale = (speakers as f64 / total_energy).sqrt().min(1.0);
    if !scale.is_finite() || scale <= 0.0 {
        return Err(BinauralError::BrirLoadFailed(
            "Invalid BRIR normalization scale".into(),
        ));
    }
    // Headroom check: verify scaled matrix cannot overflow f32 under bounded scene inputs.
    let input_bound = f64::from(crate::MAX_PCM)
        * (crate::MAX_SCENE_OBJECTS as f64 * f64::from(crate::MAX_GAIN)
            + crate::MAX_BED_CHANNELS as f64);
    if ear_l1
        .iter()
        .any(|&l1| !l1.is_finite() || l1 * scale * input_bound > f64::from(ROOM_OUTPUT_LIMIT))
    {
        return Err(BinauralError::BrirLoadFailed(
            "BRIR exceeds numeric headroom after normalization".into(),
        ));
    }
    let scale_f32 = scale as f32;
    for ch in channels.iter_mut() {
        for s in ch.iter_mut() {
            *s *= scale_f32;
        }
    }
    Ok(scale)
}

// ============================================================================
// Impulcifer multichannel WAV parser (32-bit float + 16/24/32-bit PCM, 2..=32ch)
// ============================================================================

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];
const MAX_ROOM_TAPS: usize = 1 << 20;

#[derive(Clone, Copy)]
enum WavFormat {
    Pcm16,
    Pcm24,
    Pcm32,
    Float32,
}

fn wav_err(msg: impl Into<String>) -> BinauralError {
    BinauralError::BrirLoadFailed(msg.into())
}

/// Speaker directions for Impulcifer multichannel WAV layouts (`K = channels / 2` speakers).
pub fn wav_speaker_directions(speakers: usize) -> Vec<[f64; 3]> {
    use BedChannel::*;
    let beds: &[BedChannel] = match speakers {
        1 => &[FrontCenter],
        2 => &[FrontLeft, FrontRight],
        5 => &[FrontLeft, FrontRight, FrontCenter, BackLeft, BackRight],
        6 => &[
            FrontLeft,
            FrontRight,
            FrontCenter,
            SideLeft,
            SideRight,
            BackCenter,
        ],
        7 => &[
            FrontLeft,
            FrontRight,
            FrontCenter,
            SideLeft,
            SideRight,
            BackLeft,
            BackRight,
        ],
        8 => &[
            FrontLeft,
            FrontRight,
            FrontCenter,
            SideLeft,
            SideRight,
            BackLeft,
            BackRight,
            BackCenter,
        ],
        11 => &[
            FrontLeft,
            FrontRight,
            FrontCenter,
            SideLeft,
            SideRight,
            BackLeft,
            BackRight,
            TopFrontLeft,
            TopFrontRight,
            TopBackLeft,
            TopBackRight,
        ],
        _ => &ROOM_BED_CHANNELS[..speakers.min(ROOM_CHANNELS)],
    };
    beds.iter().map(|b| unit_dir(b.direction())).collect()
}

pub(crate) fn parse_brir_wav_bytes(bytes: &[u8]) -> Result<(u32, Vec<Vec<f32>>), BinauralError> {
    if bytes.len() as u64 > MAX_PROFILE_BYTES {
        return Err(wav_err("BRIR WAV exceeds 128 MiB limit"));
    }
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(wav_err("Invalid WAV RIFF/WAVE header"));
    }
    let mut pos = 12usize;
    let mut fmt: Option<(usize, u32, WavFormat, usize)> = None;
    let mut data: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let payload_start = pos + 8;
        let payload_end = payload_start
            .checked_add(size)
            .ok_or_else(|| wav_err("WAV chunk size overflow"))?;
        if payload_end > bytes.len() {
            return Err(wav_err("Truncated WAV chunk"));
        }
        let payload = &bytes[payload_start..payload_end];
        if id == b"fmt " {
            if payload.len() < 16 {
                return Err(wav_err("WAV fmt chunk too short"));
            }
            let tag = u16::from_le_bytes(payload[0..2].try_into().unwrap());
            let channels = u16::from_le_bytes(payload[2..4].try_into().unwrap()) as usize;
            let sample_rate = u32::from_le_bytes(payload[4..8].try_into().unwrap());
            let block_align = u16::from_le_bytes(payload[12..14].try_into().unwrap()) as usize;
            let bits = u16::from_le_bytes(payload[14..16].try_into().unwrap());

            if !(2..=ROOM_CHANNELS * 2).contains(&channels) || !channels.is_multiple_of(2) {
                return Err(wav_err(format!(
                    "BRIR WAV must have an even channel count in 2..={} (got {channels})",
                    ROOM_CHANNELS * 2
                )));
            }
            if !(8_000..=192_000).contains(&sample_rate) {
                return Err(wav_err(format!(
                    "Unsupported BRIR WAV sample rate {sample_rate} Hz"
                )));
            }
            let effective_tag = if tag == WAVE_FORMAT_EXTENSIBLE {
                if payload.len() < 40 {
                    return Err(wav_err("WAVEFORMATEXTENSIBLE fmt chunk too short"));
                }
                let sub: [u8; 16] = payload[24..40].try_into().unwrap();
                if sub == KSDATAFORMAT_SUBTYPE_PCM {
                    WAVE_FORMAT_PCM
                } else if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                    WAVE_FORMAT_IEEE_FLOAT
                } else {
                    return Err(wav_err("Unsupported WAVEFORMATEXTENSIBLE subformat"));
                }
            } else {
                tag
            };
            let format = match (effective_tag, bits) {
                (WAVE_FORMAT_PCM, 16) => WavFormat::Pcm16,
                (WAVE_FORMAT_PCM, 24) => WavFormat::Pcm24,
                (WAVE_FORMAT_PCM, 32) => WavFormat::Pcm32,
                (WAVE_FORMAT_IEEE_FLOAT, 32) => WavFormat::Float32,
                _ => {
                    return Err(wav_err(format!(
                        "Unsupported WAV format tag {effective_tag} ({bits}-bit)"
                    )));
                }
            };
            let bps = (bits as usize) / 8;
            if block_align != channels * bps {
                return Err(wav_err("WAV block_align mismatch"));
            }
            fmt = Some((channels, sample_rate, format, block_align));
        } else if id == b"data" {
            data = Some(payload);
        }
        pos = payload_end + (size & 1);
    }

    let (channels, sample_rate, format, block_align) =
        fmt.ok_or_else(|| wav_err("WAV missing fmt chunk"))?;
    let data = data.ok_or_else(|| wav_err("WAV missing data chunk"))?;
    if data.is_empty() || !data.len().is_multiple_of(block_align) {
        return Err(wav_err("WAV data chunk is empty or misaligned"));
    }
    let taps = data.len() / block_align;
    if taps == 0 || taps > MAX_ROOM_TAPS {
        return Err(wav_err(format!(
            "BRIR WAV length {taps} out of range (1..={MAX_ROOM_TAPS})"
        )));
    }

    let bps = block_align / channels;
    let mut planar = vec![Vec::with_capacity(taps); channels];
    for frame in data.chunks_exact(block_align) {
        for (ch, dst) in planar.iter_mut().enumerate() {
            let off = ch * bps;
            let sample = match format {
                WavFormat::Pcm16 => {
                    i16::from_le_bytes([frame[off], frame[off + 1]]) as f32 / 32768.0
                }
                WavFormat::Pcm24 => {
                    let raw = (frame[off] as u32)
                        | ((frame[off + 1] as u32) << 8)
                        | ((frame[off + 2] as u32) << 16);
                    let signed = if (raw & 0x0080_0000) != 0 {
                        (raw | 0xFF00_0000) as i32
                    } else {
                        raw as i32
                    };
                    signed as f32 / 8_388_608.0
                }
                WavFormat::Pcm32 => {
                    let v = i32::from_le_bytes([
                        frame[off],
                        frame[off + 1],
                        frame[off + 2],
                        frame[off + 3],
                    ]);
                    (f64::from(v) / 2_147_483_648.0) as f32
                }
                WavFormat::Float32 => {
                    f32::from_le_bytes([frame[off], frame[off + 1], frame[off + 2], frame[off + 3]])
                }
            };
            if !sample.is_finite() {
                return Err(wav_err(format!("Non-finite sample in WAV channel {ch}")));
            }
            dst.push(sample);
        }
    }

    // Resample to 48 kHz if needed using the shared SOFA converter.
    if sample_rate != SAMPLE_RATE_HZ {
        let mut converter = Converter::default();
        let out_len = (taps * SAMPLE_RATE_HZ as usize).div_ceil(sample_rate as usize);
        if out_len == 0 || out_len > MAX_ROOM_TAPS {
            return Err(wav_err("Resampled BRIR length out of range"));
        }
        for ch in &mut planar {
            let mut resampled = vec![0.0_f32; out_len];
            converter
                .convert(ch, sample_rate, &mut resampled)
                .map_err(|e| wav_err(format!("BRIR resample failed: {e:?}")))?;
            *ch = resampled;
        }
    }

    Ok((SAMPLE_RATE_HZ, planar))
}

// ============================================================================
// 3-Tier realfft NUPOLS Engine (64 / 512 / 4096 sample partitions)
// ============================================================================

pub const NUPOLS_TIER0_BLOCK: usize = 64;
pub const NUPOLS_TIER1_BLOCK: usize = 512;
pub const NUPOLS_TIER2_BLOCK: usize = 4096;

const TIER0_START: usize = NUPOLS_TIER0_BLOCK; // 64
const TIER1_START: usize = 2 * NUPOLS_TIER1_BLOCK; // 1024 (8 hops = 512 samples slack)
const TIER2_START: usize = 2 * NUPOLS_TIER2_BLOCK; // 8192 (64 hops = 4096 samples slack)

const TIER0_MAX_PARTS: usize = (TIER1_START - TIER0_START) / NUPOLS_TIER0_BLOCK; // 15
const TIER1_MAX_PARTS: usize = (TIER2_START - TIER1_START) / NUPOLS_TIER1_BLOCK; // 14

#[inline]
fn cmac_add(accum: &mut [Complex32], x: &[Complex32], h: &[Complex32]) {
    debug_assert_eq!(accum.len(), x.len());
    debug_assert_eq!(accum.len(), h.len());
    for ((acc, &xv), &hv) in accum.iter_mut().zip(x.iter()).zip(h.iter()) {
        acc.re += xv.re * hv.re - xv.im * hv.im;
        acc.im += xv.re * hv.im + xv.im * hv.re;
    }
}

/// Immediate Tier 0 (B = 64, FFT = 128) covering taps 64..1024 (up to 15 partitions).
struct ImmediateTier {
    block: usize,
    bins: usize,
    channels: usize,
    parts: usize,
    /// Precomputed filter spectra: `[part][channel][bin]` for L and R ears, pre-scaled by `1/(2*B)`.
    filters_l: Vec<Complex32>,
    filters_r: Vec<Complex32>,
    /// Frequency-domain delay line: `[slot][channel][bin]`, `parts` slots.
    fdl: Vec<Complex32>,
    fdl_head: usize,
    /// Previous 64-sample input block per channel for overlap-save `[prev, curr]`.
    prev_in: Vec<f32>,
    /// Output buffer `[L, R]` for the current 64-sample hop.
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    accum_l: Vec<Complex32>,
    accum_r: Vec<Complex32>,
    fft_time: Vec<f32>,
    fft_scratch: Vec<Complex32>,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
}

impl ImmediateTier {
    fn new(
        planner: &mut RealFftPlanner<f32>,
        impulses: &[Vec<f32>],
        channels: usize,
        max_taps: usize,
    ) -> Self {
        let block = NUPOLS_TIER0_BLOCK;
        let fft_len = block * 2;
        let bins = block + 1;
        let span = max_taps
            .saturating_sub(TIER0_START)
            .min(TIER0_MAX_PARTS * block);
        let parts = span.div_ceil(block);

        let forward = planner.plan_fft_forward(fft_len);
        let inverse = planner.plan_fft_inverse(fft_len);
        let scratch_len = forward
            .get_scratch_len()
            .max(inverse.get_scratch_len())
            .max(1);

        let mut filters_l = vec![Complex32::default(); parts * channels * bins];
        let mut filters_r = vec![Complex32::default(); parts * channels * bins];
        let mut fft_time = vec![0.0_f32; fft_len];
        let mut fft_freq = vec![Complex32::default(); bins];
        let mut fft_scratch = vec![Complex32::default(); scratch_len];
        let scale = 1.0_f32 / fft_len as f32;

        for p in 0..parts {
            let tap_start = TIER0_START + p * block;
            for c in 0..channels {
                for ear in 0..2 {
                    let ir = &impulses[c * 2 + ear];
                    fft_time.fill(0.0);
                    if tap_start < ir.len() {
                        let copy_len = (ir.len() - tap_start).min(block);
                        fft_time[..copy_len].copy_from_slice(&ir[tap_start..tap_start + copy_len]);
                    }
                    let _ = forward.process_with_scratch(
                        &mut fft_time,
                        &mut fft_freq,
                        &mut fft_scratch,
                    );
                    let dst = if ear == 0 {
                        &mut filters_l
                    } else {
                        &mut filters_r
                    };
                    let off = (p * channels + c) * bins;
                    for (d, &s) in dst[off..off + bins].iter_mut().zip(&fft_freq) {
                        *d = s * scale;
                    }
                }
            }
        }

        Self {
            block,
            bins,
            channels,
            parts,
            filters_l,
            filters_r,
            fdl: vec![Complex32::default(); parts.max(1) * channels * bins],
            fdl_head: 0,
            prev_in: vec![0.0_f32; channels * block],
            out_l: vec![0.0_f32; block],
            out_r: vec![0.0_f32; block],
            accum_l: vec![Complex32::default(); bins],
            accum_r: vec![Complex32::default(); bins],
            fft_time,
            fft_scratch,
            forward,
            inverse,
        }
    }

    fn reset(&mut self) {
        self.fdl.fill(Complex32::default());
        self.fdl_head = 0;
        self.prev_in.fill(0.0);
        self.out_l.fill(0.0);
        self.out_r.fill(0.0);
    }

    /// Execute one 64-sample hop: input `curr_hop` has layout `[channel][block]`.
    fn process_hop(&mut self, curr_hop: &[f32]) {
        if self.parts == 0 {
            return;
        }
        let b = self.block;
        let bins = self.bins;
        let chs = self.channels;
        let head = self.fdl_head;

        // Forward FFT for each channel's [prev_in, curr_hop].
        for c in 0..chs {
            let prev = &self.prev_in[c * b..(c + 1) * b];
            let curr = &curr_hop[c * b..(c + 1) * b];
            self.fft_time[..b].copy_from_slice(prev);
            self.fft_time[b..2 * b].copy_from_slice(curr);
            let fdl_off = (head * chs + c) * bins;
            let _ = self.forward.process_with_scratch(
                &mut self.fft_time,
                &mut self.fdl[fdl_off..fdl_off + bins],
                &mut self.fft_scratch,
            );
            self.prev_in[c * b..(c + 1) * b].copy_from_slice(curr);
        }

        // Accumulate all partitions into accum_l and accum_r.
        self.accum_l.fill(Complex32::default());
        self.accum_r.fill(Complex32::default());
        for p in 0..self.parts {
            let slot = (head + self.parts - p) % self.parts;
            let x_base = slot * chs * bins;
            let h_base = p * chs * bins;
            for c in 0..chs {
                let x = &self.fdl[x_base + c * bins..x_base + (c + 1) * bins];
                let hl = &self.filters_l[h_base + c * bins..h_base + (c + 1) * bins];
                let hr = &self.filters_r[h_base + c * bins..h_base + (c + 1) * bins];
                cmac_add(&mut self.accum_l, x, hl);
                cmac_add(&mut self.accum_r, x, hr);
            }
        }

        // Inverse FFTs for L and R (second half of overlap-save is valid output).
        // Enforce real DC and Nyquist for realfft C2R.
        self.accum_l[0].im = 0.0;
        self.accum_l[bins - 1].im = 0.0;
        let _ = self.inverse.process_with_scratch(
            &mut self.accum_l,
            &mut self.fft_time,
            &mut self.fft_scratch,
        );
        self.out_l.copy_from_slice(&self.fft_time[b..2 * b]);

        self.accum_r[0].im = 0.0;
        self.accum_r[bins - 1].im = 0.0;
        let _ = self.inverse.process_with_scratch(
            &mut self.accum_r,
            &mut self.fft_time,
            &mut self.fft_scratch,
        );
        self.out_r.copy_from_slice(&self.fft_time[b..2 * b]);

        self.fdl_head = (head + 1) % self.parts;
    }
}

/// Amortized tail tier (Tier 1: B=512 over 8 hops; Tier 2: B=4096 over 64 hops).
/// Starts at `tap_start = 2 * B`, giving a full `B`-sample scheduling slack so forward FFTs,
/// complex MACs, and inverse FFTs are spread evenly across every 64-sample head hop.
struct AmortizedTier {
    block: usize,
    bins: usize,
    steps: usize,
    channels: usize,
    parts: usize,
    /// Precomputed filter spectra `[part][channel][bin]`, pre-scaled by `1/(2*B)`.
    filters_l: Vec<Complex32>,
    filters_r: Vec<Complex32>,
    /// Frequency-domain delay line `[slot][channel][bin]`, `parts` slots.
    fdl: Vec<Complex32>,
    fdl_head: usize,
    /// Three ping-pong input block buffers of size `channels * block`:
    /// - `fill_idx`: currently being filled by incoming 64-sample hops.
    /// - `curr_idx`: just-completed block being FFT'd during this cycle.
    /// - `prev_idx`: previous block for overlap-save `[prev_idx, curr_idx]`.
    input_bufs: [Vec<f32>; 3],
    fill_idx: usize,
    curr_idx: usize,
    prev_idx: usize,
    /// Double-buffered output `[slot][ear][block]`.
    out_l: [Vec<f32>; 2],
    out_r: [Vec<f32>; 2],
    out_read_idx: usize,
    /// Current step within `0..steps`.
    step: usize,
    /// True once the first full `B`-sample block has been collected and scheduled.
    work_active: bool,
    accum_l: Vec<Complex32>,
    accum_r: Vec<Complex32>,
    fft_time: Vec<f32>,
    fft_scratch: Vec<Complex32>,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    /// Precomputed schedule boundaries across `0..steps`.
    fwd_steps: usize,
    mac_steps: usize,
    total_macs: usize,
}

impl AmortizedTier {
    fn new(
        planner: &mut RealFftPlanner<f32>,
        impulses: &[Vec<f32>],
        channels: usize,
        block: usize,
        tap_start: usize,
        max_parts: Option<usize>,
        max_taps: usize,
    ) -> Self {
        let fft_len = block * 2;
        let bins = block + 1;
        let steps = block / NUPOLS_TIER0_BLOCK;
        debug_assert!(steps >= 4);

        let raw_span = max_taps.saturating_sub(tap_start);
        let capped_span = match max_parts {
            Some(mp) => raw_span.min(mp * block),
            None => raw_span,
        };
        let parts = capped_span.div_ceil(block);

        let forward = planner.plan_fft_forward(fft_len);
        let inverse = planner.plan_fft_inverse(fft_len);
        let scratch_len = forward
            .get_scratch_len()
            .max(inverse.get_scratch_len())
            .max(1);

        let mut filters_l = vec![Complex32::default(); parts * channels * bins];
        let mut filters_r = vec![Complex32::default(); parts * channels * bins];
        let mut fft_time = vec![0.0_f32; fft_len];
        let mut fft_freq = vec![Complex32::default(); bins];
        let mut fft_scratch = vec![Complex32::default(); scratch_len];
        let scale = 1.0_f32 / fft_len as f32;

        for p in 0..parts {
            let p_start = tap_start + p * block;
            for c in 0..channels {
                for ear in 0..2 {
                    let ir = &impulses[c * 2 + ear];
                    fft_time.fill(0.0);
                    if p_start < ir.len() {
                        let copy_len = (ir.len() - p_start).min(block);
                        fft_time[..copy_len].copy_from_slice(&ir[p_start..p_start + copy_len]);
                    }
                    let _ = forward.process_with_scratch(
                        &mut fft_time,
                        &mut fft_freq,
                        &mut fft_scratch,
                    );
                    let dst = if ear == 0 {
                        &mut filters_l
                    } else {
                        &mut filters_r
                    };
                    let off = (p * channels + c) * bins;
                    for (d, &s) in dst[off..off + bins].iter_mut().zip(&fft_freq) {
                        *d = s * scale;
                    }
                }
            }
        }

        // Partition the `steps` hops into:
        // - `0 .. fwd_steps`: forward FFTs for all `channels`
        // - `fwd_steps .. steps - 2`: complex MACs for all `parts * channels`
        // - `steps - 2`: inverse FFT for Left ear
        // - `steps - 1`: inverse FFT for Right ear
        let avail = steps - 2; // 6 for Tier 1, 62 for Tier 2
        let fwd_steps = if steps >= 64 {
            channels.min(avail / 2).max(1)
        } else {
            (avail / 3).max(1)
        };
        let mac_steps = (avail - fwd_steps).max(1);
        let total_macs = parts * channels;

        Self {
            block,
            bins,
            steps,
            channels,
            parts,
            filters_l,
            filters_r,
            fdl: vec![Complex32::default(); parts.max(1) * channels * bins],
            fdl_head: 0,
            input_bufs: [
                vec![0.0_f32; channels * block],
                vec![0.0_f32; channels * block],
                vec![0.0_f32; channels * block],
            ],
            fill_idx: 0,
            curr_idx: 1,
            prev_idx: 2,
            out_l: [vec![0.0_f32; block], vec![0.0_f32; block]],
            out_r: [vec![0.0_f32; block], vec![0.0_f32; block]],
            out_read_idx: 0,
            step: 0,
            work_active: false,
            accum_l: vec![Complex32::default(); bins],
            accum_r: vec![Complex32::default(); bins],
            fft_time,
            fft_scratch,
            forward,
            inverse,
            fwd_steps,
            mac_steps,
            total_macs,
        }
    }

    fn reset(&mut self) {
        self.fdl.fill(Complex32::default());
        self.fdl_head = 0;
        for buf in &mut self.input_bufs {
            buf.fill(0.0);
        }
        self.fill_idx = 0;
        self.curr_idx = 1;
        self.prev_idx = 2;
        for buf in &mut self.out_l {
            buf.fill(0.0);
        }
        for buf in &mut self.out_r {
            buf.fill(0.0);
        }
        self.out_read_idx = 0;
        self.step = 0;
        self.work_active = false;
        self.accum_l.fill(Complex32::default());
        self.accum_r.fill(Complex32::default());
    }

    /// Feed one 64-sample hop into the fill buffer and execute this hop's amortized work slice.
    /// Returns the `(out_l_slice, out_r_slice)` of length 64 for the current hop.
    fn process_hop(&mut self, curr_hop: &[f32]) -> (&[f32], &[f32]) {
        if self.parts == 0 {
            return (
                &self.out_l[0][..NUPOLS_TIER0_BLOCK],
                &self.out_r[0][..NUPOLS_TIER0_BLOCK],
            );
        }

        let hop_off = self.step * NUPOLS_TIER0_BLOCK;
        let b = self.block;
        let chs = self.channels;
        let bins = self.bins;

        // 1. Copy this 64-sample hop into `input_bufs[fill_idx]` at `hop_off`.
        let fill = &mut self.input_bufs[self.fill_idx];
        for c in 0..chs {
            let dst_start = c * b + hop_off;
            let src_start = c * NUPOLS_TIER0_BLOCK;
            fill[dst_start..dst_start + NUPOLS_TIER0_BLOCK]
                .copy_from_slice(&curr_hop[src_start..src_start + NUPOLS_TIER0_BLOCK]);
        }

        // 2. Execute this hop's amortized slice of the previous completed block.
        if self.work_active {
            let step = self.step;
            let write_idx = self.out_read_idx ^ 1;
            if step < self.fwd_steps {
                if step == 0 {
                    self.accum_l.fill(Complex32::default());
                    self.accum_r.fill(Complex32::default());
                }
                let c_start = (step * chs) / self.fwd_steps;
                let c_end = ((step + 1) * chs) / self.fwd_steps;
                let head = self.fdl_head;
                for c in c_start..c_end {
                    self.fft_time[..b]
                        .copy_from_slice(&self.input_bufs[self.prev_idx][c * b..(c + 1) * b]);
                    self.fft_time[b..2 * b]
                        .copy_from_slice(&self.input_bufs[self.curr_idx][c * b..(c + 1) * b]);
                    let fdl_off = (head * chs + c) * bins;
                    let _ = self.forward.process_with_scratch(
                        &mut self.fft_time,
                        &mut self.fdl[fdl_off..fdl_off + bins],
                        &mut self.fft_scratch,
                    );
                }
            } else if step < self.steps - 2 {
                let mac_step = step - self.fwd_steps;
                let m_start = (mac_step * self.total_macs) / self.mac_steps;
                let m_end = ((mac_step + 1) * self.total_macs) / self.mac_steps;
                let head = self.fdl_head;
                for m in m_start..m_end {
                    let p = m / chs;
                    let c = m % chs;
                    let slot = (head + self.parts - p) % self.parts;
                    let x_off = (slot * chs + c) * bins;
                    let h_off = (p * chs + c) * bins;
                    cmac_add(
                        &mut self.accum_l,
                        &self.fdl[x_off..x_off + bins],
                        &self.filters_l[h_off..h_off + bins],
                    );
                    cmac_add(
                        &mut self.accum_r,
                        &self.fdl[x_off..x_off + bins],
                        &self.filters_r[h_off..h_off + bins],
                    );
                }
            } else if step == self.steps - 2 {
                self.accum_l[0].im = 0.0;
                self.accum_l[bins - 1].im = 0.0;
                let _ = self.inverse.process_with_scratch(
                    &mut self.accum_l,
                    &mut self.fft_time,
                    &mut self.fft_scratch,
                );
                self.out_l[write_idx].copy_from_slice(&self.fft_time[b..2 * b]);
            } else if step == self.steps - 1 {
                self.accum_r[0].im = 0.0;
                self.accum_r[bins - 1].im = 0.0;
                let _ = self.inverse.process_with_scratch(
                    &mut self.accum_r,
                    &mut self.fft_time,
                    &mut self.fft_scratch,
                );
                self.out_r[write_idx].copy_from_slice(&self.fft_time[b..2 * b]);
                self.fdl_head = (self.fdl_head + 1) % self.parts;
            }
        }

        self.step += 1;
        if self.step == self.steps {
            // A full B-sample input block just finished filling!
            // Rotate the 3 input buffers: old prev -> new fill, old curr -> new prev, old fill -> new curr.
            let next_fill = self.prev_idx;
            self.prev_idx = self.curr_idx;
            self.curr_idx = self.fill_idx;
            self.fill_idx = next_fill;
            // Flip output buffer so the block we just finished computing becomes ready for the next hop!
            if self.work_active {
                self.out_read_idx ^= 1;
            }
            self.work_active = true;
            self.step = 0;
        }

        let read_idx = self.out_read_idx;
        let next_hop_off = self.step * NUPOLS_TIER0_BLOCK;
        (
            &self.out_l[read_idx][next_hop_off..next_hop_off + NUPOLS_TIER0_BLOCK],
            &self.out_r[read_idx][next_hop_off..next_hop_off + NUPOLS_TIER0_BLOCK],
        )
    }
}

/// Complete 3-tier multichannel NUPOLS convolver (direct 0..64 + Tier 0 64 + Tier 1 512 + Tier 2 4096).
pub struct NupolsConvolver {
    channels: usize,
    max_taps: usize,
    /// Direct time-domain head taps `[channel][ear][64]` (reversed for contiguous dot product).
    head_l: Vec<[f32; NUPOLS_TIER0_BLOCK]>,
    head_r: Vec<[f32; NUPOLS_TIER0_BLOCK]>,
    head_len_l: Vec<usize>,
    head_len_r: Vec<usize>,
    /// Mirrored circular input ring per channel (`2 * 64 = 128` floats per channel).
    head_ring: Vec<[f32; NUPOLS_TIER0_BLOCK * 2]>,
    head_pos: usize,
    /// Accumulating 64-sample hop buffer `[channel][64]`.
    hop_in: Vec<f32>,
    /// Cached tail output for the current 64-sample hop `[L, R]`.
    tail_out_l: [f32; NUPOLS_TIER0_BLOCK],
    tail_out_r: [f32; NUPOLS_TIER0_BLOCK],
    hop_cursor: usize,
    tier0: ImmediateTier,
    tier1: AmortizedTier,
    tier2: AmortizedTier,
}

impl NupolsConvolver {
    /// Construct a multichannel 64/512/4096 NUPOLS convolver from `2 * channels` impulse slices
    /// ordered `[ch0_L, ch0_R, ch1_L, ch1_R, ...]` on the control thread.
    pub fn new(impulses: &[Vec<f32>], channels: usize) -> Result<Self, BinauralError> {
        if channels == 0 || impulses.len() != channels * 2 {
            return Err(BinauralError::BrirLoadFailed(
                "Invalid NUPOLS channel/impulse count".into(),
            ));
        }
        let max_taps = impulses.iter().map(Vec::len).max().unwrap_or(0);
        if max_taps == 0 {
            return Err(BinauralError::BrirLoadFailed("Empty BRIR impulses".into()));
        }

        let mut head_l = vec![[0.0_f32; NUPOLS_TIER0_BLOCK]; channels];
        let mut head_r = vec![[0.0_f32; NUPOLS_TIER0_BLOCK]; channels];
        let mut head_len_l = vec![0usize; channels];
        let mut head_len_r = vec![0usize; channels];

        for c in 0..channels {
            let irl = &impulses[c * 2];
            let hl = irl.len().min(NUPOLS_TIER0_BLOCK);
            head_len_l[c] = hl;
            for k in 0..hl {
                head_l[c][hl - 1 - k] = irl[k];
            }
            let irr = &impulses[c * 2 + 1];
            let hr = irr.len().min(NUPOLS_TIER0_BLOCK);
            head_len_r[c] = hr;
            for k in 0..hr {
                head_r[c][hr - 1 - k] = irr[k];
            }
        }

        let mut planner = RealFftPlanner::<f32>::new();
        let tier0 = ImmediateTier::new(&mut planner, impulses, channels, max_taps);
        let tier1 = AmortizedTier::new(
            &mut planner,
            impulses,
            channels,
            NUPOLS_TIER1_BLOCK,
            TIER1_START,
            Some(TIER1_MAX_PARTS),
            max_taps,
        );
        let tier2 = AmortizedTier::new(
            &mut planner,
            impulses,
            channels,
            NUPOLS_TIER2_BLOCK,
            TIER2_START,
            None,
            max_taps,
        );

        Ok(Self {
            channels,
            max_taps,
            head_l,
            head_r,
            head_len_l,
            head_len_r,
            head_ring: vec![[0.0_f32; NUPOLS_TIER0_BLOCK * 2]; channels],
            head_pos: 0,
            hop_in: vec![0.0_f32; channels * NUPOLS_TIER0_BLOCK],
            tail_out_l: [0.0_f32; NUPOLS_TIER0_BLOCK],
            tail_out_r: [0.0_f32; NUPOLS_TIER0_BLOCK],
            hop_cursor: 0,
            tier0,
            tier1,
            tier2,
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn max_taps(&self) -> usize {
        self.max_taps
    }

    pub fn tail_frames(&self) -> usize {
        self.max_taps.saturating_sub(1)
    }

    pub fn reset(&mut self) {
        for r in &mut self.head_ring {
            r.fill(0.0);
        }
        self.head_pos = 0;
        self.hop_in.fill(0.0);
        self.tail_out_l.fill(0.0);
        self.tail_out_r.fill(0.0);
        self.hop_cursor = 0;
        self.tier0.reset();
        self.tier1.reset();
        self.tier2.reset();
    }

    /// Zero-allocation audio-thread multichannel processing.
    /// `inputs` has at least `self.channels` slices of length `out.len()`.
    pub fn process(&mut self, inputs: &[&[f32]], out: &mut [[f32; 2]]) {
        let chs = self.channels.min(inputs.len());
        let b = NUPOLS_TIER0_BLOCK;
        for (i, dst) in out.iter_mut().enumerate() {
            let mut sum_l = self.tail_out_l[self.hop_cursor];
            let mut sum_r = self.tail_out_r[self.hop_cursor];

            // Direct time-domain head (taps 0..64) with mirrored circular ring.
            let pos = self.head_pos;
            let end = pos + b;
            for c in 0..chs {
                let x = inputs[c][i];
                let ring = &mut self.head_ring[c];
                ring[pos] = x;
                ring[end] = x;
                self.hop_in[c * b + self.hop_cursor] = x;

                let hl = self.head_len_l[c];
                if hl > 0 {
                    let slice = &ring[end + 1 - hl..=end];
                    let taps = &self.head_l[c][..hl];
                    let mut acc = 0.0_f32;
                    for (&a, &t) in slice.iter().zip(taps.iter()) {
                        acc += a * t;
                    }
                    sum_l += acc;
                }
                let hr = self.head_len_r[c];
                if hr > 0 {
                    let slice = &ring[end + 1 - hr..=end];
                    let taps = &self.head_r[c][..hr];
                    let mut acc = 0.0_f32;
                    for (&a, &t) in slice.iter().zip(taps.iter()) {
                        acc += a * t;
                    }
                    sum_r += acc;
                }
            }

            dst[0] = sum_l;
            dst[1] = sum_r;

            self.head_pos = (pos + 1) & (b - 1);
            self.hop_cursor += 1;
            if self.hop_cursor == b {
                self.hop_cursor = 0;
                self.tier0.process_hop(&self.hop_in);
                let (t1_l, t1_r) = self.tier1.process_hop(&self.hop_in);
                let (t2_l, t2_r) = self.tier2.process_hop(&self.hop_in);
                for k in 0..b {
                    self.tail_out_l[k] = self.tier0.out_l[k] + t1_l[k] + t2_l[k];
                    self.tail_out_r[k] = self.tier0.out_r[k] + t1_r[k] + t2_r[k];
                }
            }
        }
    }
}

// ============================================================================
// Multichannel NupolsRoom implementing MeasuredRoom (WAV + 4D SOFA + HeadPose)
// ============================================================================

struct OrientationEntry {
    /// Listener forward unit vector in world Right/Front/Up axes (for orientation matching).
    forward_rfu: [f64; 3],
    /// Speaker directions in Windows axes `[right, up, back]` for this orientation.
    speaker_dirs: Vec<[f64; 3]>,
    convolver: NupolsConvolver,
}

/// Multichannel 64/512/4096 NUPOLS measured room supporting Impulcifer WAV and 4D SOFA rooms,
/// 16-channel directional routing, virtual-speaker projection, and head tracking.
pub struct NupolsRoom {
    orientations: Vec<OrientationEntry>,
    active_orientation: usize,
    outgoing_orientation: Option<usize>,
    orientation_fade: usize,
    /// Pre-allocated per-speaker planar scratch buffer (`ROOM_CHANNELS * max_block`).
    mapped_bus: Vec<f32>,
    /// Pre-allocated crossfade scratch buffer for multi-orientation head tracking.
    fade_out_buf: Vec<[f32; 2]>,
    /// Pre-allocated canonical bed directions.
    bed_dirs: [[f64; 3]; ROOM_CHANNELS],
    /// Preparation diagnostics for inspection and tests.
    info: BrirPreparationInfo,
}

impl NupolsRoom {
    /// Load a measured room from a local `.wav` or `.sofa` file on the control thread.
    /// Enforces `ProfileKind::Brir` path validation, handle verification, and 128 MiB limit.
    pub fn load(path: &str, decay_trim_s: Option<f32>) -> Result<Self, BinauralError> {
        let bytes = ProfileKind::Brir
            .read(path)
            .map_err(|e| BinauralError::BrirLoadFailed(e.to_string()))?;
        if path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("sofa"))
        {
            Self::from_sofa_bytes(bytes, decay_trim_s)
        } else {
            Self::from_wav_bytes(&bytes, decay_trim_s)
        }
    }

    /// Build a `NupolsRoom` from in-memory Impulcifer/multichannel WAV bytes on the control thread.
    pub fn from_wav_bytes(bytes: &[u8], decay_trim_s: Option<f32>) -> Result<Self, BinauralError> {
        let (sr, mut channels) = parse_brir_wav_bytes(bytes)?;
        let speakers = channels.len() / 2;
        let raw_frames = channels.iter().map(Vec::len).max().unwrap_or(0);
        let detected_onset = detect_matrix_onset(&channels);
        let onset_after_trim = trim_leading_and_fade(&mut channels, detected_onset);
        let lundeby = apply_lundeby_decay_trim(&mut channels, onset_after_trim, decay_trim_s, sr);
        let normalization_gain = normalize_room_matrix(&mut channels, speakers)?;
        let trimmed_frames = channels.iter().map(Vec::len).max().unwrap_or(0);

        let speaker_dirs = wav_speaker_directions(speakers);
        let convolver = NupolsConvolver::new(&channels, speakers)?;

        Ok(Self {
            orientations: vec![OrientationEntry {
                forward_rfu: [0.0, 1.0, 0.0],
                speaker_dirs,
                convolver,
            }],
            active_orientation: 0,
            outgoing_orientation: None,
            orientation_fade: 0,
            mapped_bus: vec![0.0_f32; ROOM_CHANNELS * 4096],
            fade_out_buf: vec![[0.0_f32; 2]; 4096],
            bed_dirs: room_bed_directions(),
            info: BrirPreparationInfo {
                speakers,
                orientations: 1,
                raw_frames,
                trimmed_frames,
                detected_onset,
                normalization_gain,
                lundeby,
            },
        })
    }

    /// Build a `NupolsRoom` from raw 4D SOFA bytes (`SingleRoomMIMOSRIR` or `MultiSpeakerBRIR`).
    pub fn from_sofa_bytes(
        bytes: Vec<u8>,
        decay_trim_s: Option<f32>,
    ) -> Result<Self, BinauralError> {
        let profile = RoomProfile::from_bytes(bytes)
            .map_err(|e| BinauralError::BrirLoadFailed(format!("{e:?}")))?;
        Self::from_sofa_profile(&profile, decay_trim_s)
    }

    /// Build a `NupolsRoom` from a decoded `sofa::RoomProfile` on the control thread.
    pub fn from_sofa_profile(
        profile: &RoomProfile,
        decay_trim_s: Option<f32>,
    ) -> Result<Self, BinauralError> {
        let measurements = profile.measurements();
        let emitters = profile.metadata().emitters;
        if measurements.is_empty() || emitters == 0 {
            return Err(BinauralError::BrirLoadFailed(
                "SOFA room has no measurements or emitters".into(),
            ));
        }
        let speakers = emitters.min(ROOM_CHANNELS);

        type RawOrientation = (Vec<Vec<f32>>, Vec<[f64; 3]>, [f64; 3]);
        // Extract all measurements × speakers × 2 ears with Data.Delay applied once.
        let mut all_orientations: Vec<RawOrientation> = Vec::with_capacity(measurements.len());
        let mut global_raw_frames = 0usize;

        for (m, meas) in measurements.iter().enumerate() {
            let mut chs = Vec::with_capacity(speakers * 2);
            let mut dirs = Vec::with_capacity(speakers);

            for e in 0..speakers {
                // Convert SOFA head-relative [front, left, up] to Windows [right, up, back].
                let rel = profile.emitter_relative_m(m, e).unwrap_or([1.0, 0.0, 0.0]);
                let win_dir = unit_dir([-f64::from(rel[1]), f64::from(rel[2]), -f64::from(rel[0])]);
                dirs.push(win_dir);

                for ear in 0..2 {
                    let resp = profile.response(m, ear, e).ok_or_else(|| {
                        BinauralError::BrirLoadFailed("Missing SOFA room response".into())
                    })?;
                    let delay = resp.delay_samples.max(0.0);
                    let int_delay = delay.floor() as usize;
                    let frac = (delay - int_delay as f64) as f32;
                    let total_len = (resp.samples.len() + int_delay + usize::from(frac > 1e-6))
                        .min(MAX_ROOM_TAPS);
                    let mut buf = vec![0.0_f32; total_len];
                    if frac <= 1e-6 {
                        let copy_len = resp.samples.len().min(total_len.saturating_sub(int_delay));
                        buf[int_delay..int_delay + copy_len]
                            .copy_from_slice(&resp.samples[..copy_len]);
                    } else {
                        for (i, &s) in resp.samples.iter().enumerate() {
                            let idx0 = int_delay + i;
                            if idx0 < total_len {
                                buf[idx0] += s * (1.0 - frac);
                            }
                            if idx0 + 1 < total_len {
                                buf[idx0 + 1] += s * frac;
                            }
                        }
                    }
                    global_raw_frames = global_raw_frames.max(buf.len());
                    chs.push(buf);
                }
            }

            // SOFA listener view [front, left, up] -> RFU [right, front, up] = [-left, front, up].
            let v = meas.listener.view;
            let forward_rfu = unit_dir([-f64::from(v[1]), f64::from(v[0]), f64::from(v[2])]);
            all_orientations.push((chs, dirs, forward_rfu));
        }

        // Compute one shared earliest credible onset across all orientations and channels.
        let detected_onset = all_orientations
            .iter()
            .filter_map(|(chs, _, _)| chs.iter().filter_map(|c| detect_channel_onset(c)).min())
            .min()
            .unwrap_or(0);

        let mut orientations = Vec::with_capacity(all_orientations.len());
        let mut last_lundeby = None;
        let mut last_gain = 1.0_f64;
        let mut trimmed_frames = 0usize;

        for (mut chs, dirs, forward_rfu) in all_orientations {
            let onset_after = trim_leading_and_fade(&mut chs, detected_onset);
            let lundeby =
                apply_lundeby_decay_trim(&mut chs, onset_after, decay_trim_s, SAMPLE_RATE_HZ);
            if lundeby.is_some() {
                last_lundeby = lundeby;
            }
            last_gain = normalize_room_matrix(&mut chs, speakers)?;
            trimmed_frames = trimmed_frames.max(chs.iter().map(Vec::len).max().unwrap_or(0));
            let convolver = NupolsConvolver::new(&chs, speakers)?;
            orientations.push(OrientationEntry {
                forward_rfu,
                speaker_dirs: dirs,
                convolver,
            });
        }

        Ok(Self {
            orientations,
            active_orientation: 0,
            outgoing_orientation: None,
            orientation_fade: 0,
            mapped_bus: vec![0.0_f32; ROOM_CHANNELS * 4096],
            fade_out_buf: vec![[0.0_f32; 2]; 4096],
            bed_dirs: room_bed_directions(),
            info: BrirPreparationInfo {
                speakers,
                orientations: measurements.len(),
                raw_frames: global_raw_frames,
                trimmed_frames,
                detected_onset,
                normalization_gain: last_gain,
                lundeby: last_lundeby,
            },
        })
    }

    /// Build a `NupolsRoom` directly from pre-built planar impulse vectors `[sp0_L, sp0_R, ...]`
    /// and speaker directions (in Windows axes) on the control thread.
    pub fn from_impulses(
        mut impulses: Vec<Vec<f32>>,
        speaker_dirs: Vec<[f64; 3]>,
        decay_trim_s: Option<f32>,
    ) -> Result<Self, BinauralError> {
        let speakers = speaker_dirs.len();
        if speakers == 0 || speakers > ROOM_CHANNELS || impulses.len() != speakers * 2 {
            return Err(BinauralError::BrirLoadFailed(
                "Invalid BRIR speaker/impulse dimensions".into(),
            ));
        }
        let raw_frames = impulses.iter().map(Vec::len).max().unwrap_or(0);
        let detected_onset = detect_matrix_onset(&impulses);
        let onset_after = trim_leading_and_fade(&mut impulses, detected_onset);
        let lundeby =
            apply_lundeby_decay_trim(&mut impulses, onset_after, decay_trim_s, SAMPLE_RATE_HZ);
        let normalization_gain = normalize_room_matrix(&mut impulses, speakers)?;
        let trimmed_frames = impulses.iter().map(Vec::len).max().unwrap_or(0);
        let dirs: Vec<[f64; 3]> = speaker_dirs.into_iter().map(unit_dir).collect();
        let convolver = NupolsConvolver::new(&impulses, speakers)?;

        Ok(Self {
            orientations: vec![OrientationEntry {
                forward_rfu: [0.0, 1.0, 0.0],
                speaker_dirs: dirs,
                convolver,
            }],
            active_orientation: 0,
            outgoing_orientation: None,
            orientation_fade: 0,
            mapped_bus: vec![0.0_f32; ROOM_CHANNELS * 4096],
            fade_out_buf: vec![[0.0_f32; 2]; 4096],
            bed_dirs: room_bed_directions(),
            info: BrirPreparationInfo {
                speakers,
                orientations: 1,
                raw_frames,
                trimmed_frames,
                detected_onset,
                normalization_gain,
                lundeby,
            },
        })
    }

    pub fn info(&self) -> BrirPreparationInfo {
        self.info
    }

    fn nearest_orientation(&self, pose: &HeadPose) -> usize {
        if self.orientations.len() <= 1 || pose.flags & 1 == 0 {
            return 0;
        }
        // Head forward vector in world RFU axes = R(q) * [0, 1, 0].
        let [x, y, z, w] = pose.quat_xyzw.map(f64::from);
        let norm_sq = x * x + y * y + z * z + w * w;
        if !norm_sq.is_finite() || norm_sq < 1e-12 {
            return 0;
        }
        let inv = 2.0 / norm_sq;
        let head_fwd = unit_dir([
            inv * (x * y - w * z),
            1.0 - inv * (x * x + z * z),
            inv * (y * z + w * x),
        ]);
        self.orientations
            .iter()
            .enumerate()
            .max_by(|a, b| {
                let da = a.1.forward_rfu[0] * head_fwd[0]
                    + a.1.forward_rfu[1] * head_fwd[1]
                    + a.1.forward_rfu[2] * head_fwd[2];
                let db = b.1.forward_rfu[0] * head_fwd[0]
                    + b.1.forward_rfu[1] * head_fwd[1]
                    + b.1.forward_rfu[2] * head_fwd[2];
                da.total_cmp(&db)
            })
            .map_or(0, |(idx, _)| idx)
    }

    /// Map 16 canonical bed inputs into the active orientation's speaker channels,
    /// applying head-pose rotation for single-orientation rooms.
    fn map_inputs_into_bus(
        &mut self,
        inputs: &[&[f32]],
        pose: &HeadPose,
        orientation_idx: usize,
        frames: usize,
    ) -> usize {
        let speakers = self.orientations[orientation_idx].convolver.channels();
        let rotate_inputs = self.orientations.len() == 1 && (pose.flags & 1 != 0);

        // Zero only the active speaker slices for this block.
        for s in 0..speakers {
            let start = s * frames;
            self.mapped_bus[start..start + frames].fill(0.0);
        }

        // Fast path: 16 speakers matching canonical beds and no head rotation.
        let canonical_exact = !rotate_inputs
            && speakers == ROOM_CHANNELS
            && inputs.len() == ROOM_CHANNELS
            && self.orientations[orientation_idx]
                .speaker_dirs
                .iter()
                .zip(self.bed_dirs.iter())
                .all(|(a, b)| a[0] * b[0] + a[1] * b[1] + a[2] * b[2] >= 1.0 - 1e-6);

        if canonical_exact {
            for (s, src) in inputs.iter().take(speakers).enumerate() {
                let start = s * frames;
                self.mapped_bus[start..start + frames].copy_from_slice(&src[..frames]);
            }
            return speakers;
        }

        let sp_dirs = &self.orientations[orientation_idx].speaker_dirs;
        let mut weights = [(0usize, 0.0_f32); 3];
        for (in_idx, &src) in inputs.iter().take(ROOM_CHANNELS).enumerate() {
            // Skip silent channels to save work on sparse scenes.
            if src[..frames].iter().all(|&v| v == 0.0) {
                continue;
            }
            let dir = if rotate_inputs {
                pose.relative_direction(self.bed_dirs[in_idx])
            } else {
                self.bed_dirs[in_idx]
            };
            let count = project_direction_weights(dir, sp_dirs, &mut weights);
            for &(sp, g) in &weights[..count] {
                if sp < speakers && g != 0.0 {
                    let dst = &mut self.mapped_bus[sp * frames..(sp + 1) * frames];
                    for (d, &x) in dst.iter_mut().zip(&src[..frames]) {
                        *d += g * x;
                    }
                }
            }
        }
        speakers
    }
}

impl MeasuredRoom for NupolsRoom {
    fn reset(&mut self) {
        for o in &mut self.orientations {
            o.convolver.reset();
        }
        self.active_orientation = 0;
        self.outgoing_orientation = None;
        self.orientation_fade = 0;
    }

    fn tail_frames(&self) -> usize {
        self.orientations
            .iter()
            .map(|o| o.convolver.tail_frames())
            .max()
            .unwrap_or(0)
    }

    fn channels(&self) -> usize {
        ROOM_CHANNELS
    }

    fn supports_multichannel(&self) -> bool {
        true
    }

    fn process(&mut self, stereo: &mut [[f32; 2]]) {
        let frames = stereo.len();
        if frames == 0 || frames > 4096 {
            return;
        }
        // Fallback stereo path: feed L into FrontLeft (0) and R into FrontRight (1)
        // using pre-allocated buffers (no stack arrays, zero heap allocations).
        let active = self.active_orientation;
        let speakers = self.orientations[active].convolver.channels();
        for s in 0..speakers {
            self.mapped_bus[s * frames..(s + 1) * frames].fill(0.0);
        }
        for (i, &[l, r]) in stereo.iter().enumerate() {
            self.mapped_bus[i] = l;
            if speakers > 1 {
                self.mapped_bus[frames + i] = r;
            }
        }
        let mut slice_ptrs: [&[f32]; ROOM_CHANNELS] = [&[]; ROOM_CHANNELS];
        for (s, slot) in slice_ptrs.iter_mut().take(speakers).enumerate() {
            *slot = &self.mapped_bus[s * frames..(s + 1) * frames];
        }
        self.orientations[active]
            .convolver
            .process(&slice_ptrs[..speakers], stereo);
    }

    fn process_multichannel(&mut self, inputs: &[&[f32]], pose: &HeadPose, out: &mut [[f32; 2]]) {
        let frames = out.len();
        if frames == 0 || frames > 4096 {
            return;
        }

        // Handle multi-orientation head tracking with 20 ms equal-power crossfade.
        let target_orient = self.nearest_orientation(pose);
        if target_orient != self.active_orientation && self.orientation_fade == 0 {
            self.outgoing_orientation = Some(self.active_orientation);
            self.active_orientation = target_orient;
            self.orientations[target_orient].convolver.reset();
            self.orientation_fade = FADE;
        }

        let active = self.active_orientation;
        let speakers = self.map_inputs_into_bus(inputs, pose, active, frames);
        {
            let mut slice_ptrs: [&[f32]; ROOM_CHANNELS] = [&[]; ROOM_CHANNELS];
            for (s, slot) in slice_ptrs.iter_mut().take(speakers).enumerate() {
                *slot = &self.mapped_bus[s * frames..(s + 1) * frames];
            }
            self.orientations[active]
                .convolver
                .process(&slice_ptrs[..speakers], out);
        }

        if let Some(old_idx) = self.outgoing_orientation
            && self.orientation_fade > 0
        {
            let old_speakers = self.map_inputs_into_bus(inputs, pose, old_idx, frames);
            let mut slice_ptrs: [&[f32]; ROOM_CHANNELS] = [&[]; ROOM_CHANNELS];
            for (s, slot) in slice_ptrs.iter_mut().take(old_speakers).enumerate() {
                *slot = &self.mapped_bus[s * frames..(s + 1) * frames];
            }
            let fade_buf = &mut self.fade_out_buf[..frames];
            self.orientations[old_idx]
                .convolver
                .process(&slice_ptrs[..old_speakers], fade_buf);
            for (dst, &old_val) in out.iter_mut().zip(fade_buf.iter()) {
                if self.orientation_fade > 0 {
                    let u = (FADE - self.orientation_fade) as f64 / FADE as f64;
                    let angle = FRAC_PI_2 * u;
                    let w_old = angle.cos() as f32;
                    let w_new = angle.sin() as f32;
                    dst[0] = w_old * old_val[0] + w_new * dst[0];
                    dst[1] = w_old * old_val[1] + w_new * dst[1];
                    self.orientation_fade -= 1;
                }
            }
            if self.orientation_fade == 0 {
                self.orientations[old_idx].convolver.reset();
                self.outgoing_orientation = None;
            }
        }
    }
}
