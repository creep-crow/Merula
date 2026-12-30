//! Prepare directional room responses on the control thread. A common
//! recording origin and gain preserve timing and level differences across
//! speakers and ears. No HRTF equalization or minimum-phase conversion.

mod decay;
mod wav;

use crate::{
    BedChannel, BinauralError, MAX_BED_CHANNELS, MAX_GAIN, MAX_PCM, MAX_SCENE_OBJECTS,
    mixer::ROOM_OUTPUT_LIMIT,
    profile_file::{MAX_PROFILE_BYTES, ProfileKind},
    sofa::{Measurement, RoomProfile, RoomResponse},
};
pub use decay::DecayEstimate;
use std::f64::consts::PI;
pub use wav::is_multichannel_wav;

type Result<T> = std::result::Result<T, BinauralError>;
const MAX_VALUES: usize = MAX_PROFILE_BYTES as usize / size_of::<f32>();
const HALF: usize = 24;

pub const IMPULCIFER_BEDS: [BedChannel; 7] = [
    BedChannel::FrontLeft,
    BedChannel::FrontRight,
    BedChannel::FrontCenter,
    BedChannel::BackLeft,
    BedChannel::BackRight,
    BedChannel::SideLeft,
    BedChannel::SideRight,
];

/// Number of samples included in the direct-arrival energy window for the
/// passive DRR diagnostic. Five milliseconds covers the measured direct pulse
/// and its fractional-delay guard while keeping the first early reflections in
/// the reverberant bucket.
pub const DEFAULT_DRR_DIRECT_WINDOW_FRAMES: usize = 240;

/// Control-thread estimate of direct-to-reverberant energy.
///
/// The estimate is derived from immutable prepared BRIR samples and is never
/// consulted by the renderer. `direct_power` and `reverberant_power` are sums
/// over both ears and all emitters. `drr_db` is finite and clamped for safe
/// telemetry serialization. A profile with no measurable energy has
/// `valid == false`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DrrTelemetry {
    pub direct_power: f64,
    pub reverberant_power: f64,
    pub drr_db: f32,
    pub direct_window_frames: u32,
    pub valid: bool,
}

impl DrrTelemetry {
    fn from_power(direct_power: f64, reverberant_power: f64, direct_window_frames: usize) -> Self {
        let valid =
            direct_power.is_finite() && reverberant_power.is_finite() && direct_power > 1e-24;
        let drr_db = if valid {
            (10. * (direct_power / reverberant_power.max(1e-24)).log10()).clamp(-120., 120.) as f32
        } else {
            0.
        };
        Self {
            direct_power: if direct_power.is_finite() {
                direct_power.max(0.)
            } else {
                0.
            },
            reverberant_power: if reverberant_power.is_finite() {
                reverberant_power.max(0.)
            } else {
                0.
            },
            drr_db,
            direct_window_frames: direct_window_frames.min(u32::MAX as usize) as u32,
            valid,
        }
    }
}

/// Estimate DRR for one stereo response without modifying it.
pub fn estimate_drr(
    ears: &[Vec<f32>; 2],
    onset: usize,
    direct_window_frames: usize,
) -> DrrTelemetry {
    let window = direct_window_frames.max(1);
    let mut direct = 0.;
    let mut reverberant = 0.;
    for ear in ears {
        let start = onset.min(ear.len());
        let end = start.saturating_add(window).min(ear.len());
        for &sample in &ear[start..end] {
            let x = f64::from(sample);
            if x.is_finite() {
                direct += x * x;
            }
        }
        for &sample in &ear[end..] {
            let x = f64::from(sample);
            if x.is_finite() {
                reverberant += x * x;
            }
        }
    }
    DrrTelemetry::from_power(direct, reverberant, window)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferencePlane {
    FreeField,
    DiffuseField,
    BlockedEarCanal,
    Eardrum,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrirCompensation {
    Unknown,
    Uncompensated(ReferencePlane),
    BakedIn,
}

#[derive(Debug, Clone)]
pub struct BrirEmitter {
    /// Unit vector in listener-relative Windows axes, right/up/back.
    pub direction: [f64; 3],
    /// Left and right FIRs at 48 kHz. Prepared responses already include delay and gain.
    pub ir: [Vec<f32>; 2],
    pub measurement: usize,
    /// Index in SOFA E or in IMPULCIFER_BEDS, even when a WAV omits speakers.
    pub emitter: usize,
}

#[derive(Debug)]
pub struct PreparedBrir {
    /// In measurement-major order for SOFA. Never collapse listener poses.
    pub emitters: Vec<BrirEmitter>,
    pub measurements: Vec<Measurement>,
    pub wav_layout: bool,
    /// First credible arrival relative to the start of the prepared IRs.
    pub onset: usize,
    // Measurement, emitter and first arriving ear for each input column.
    // Preserve the detection on the source data, before fractional-delay
    // pre-ringing or a decay window can move a threshold crossing.
    column_onsets: Vec<(usize, usize, usize)>,
    /// Number of samples removed from every channel, including any common guard.
    pub removed_frames: usize,
    /// SOFA delay-origin shift plus the common fractional-delay FIR guard.
    pub origin_shift_samples: f64,
    /// Shared gain already applied to the samples.
    pub gain: f32,
    /// One optional fit for each stereo response, in emitter order.
    pub decay: Vec<Option<DecayEstimate>>,
    pub compensation: BrirCompensation,
}

fn classify_provenance(provenance: &crate::sofa::Provenance) -> BrirCompensation {
    let text = [
        provenance.title.as_deref(),
        provenance.database_name.as_deref(),
        provenance.listener_short_name.as_deref(),
        provenance.receiver_description.as_deref(),
        provenance.room_description.as_deref(),
        provenance.listener_description.as_deref(),
        provenance.origin.as_deref(),
        provenance.comment.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("; ")
    .to_ascii_lowercase();
    fn words(value: &str) -> Vec<&str> {
        value
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect()
    }
    fn has_phrase(haystack: &str, needle: &str) -> bool {
        let haystack = words(haystack);
        let needle = words(needle);
        !needle.is_empty()
            && needle.len() <= haystack.len()
            && haystack
                .windows(needle.len())
                .any(|window| window == needle.as_slice())
    }
    let baked = [
        "headphone eq",
        "headphone compensation",
        "hp eq",
        "hptf",
        "impulcifer",
        "hesuvi",
        "equalized for headphone",
        "compensated for headphone",
        "headphone compensated",
        "headphone equalized",
        "equalized for headphones",
        "compensated for headphones",
    ];
    let negated = [
        "no headphone eq",
        "no headphone compensation",
        "no hp eq",
        "no hptf",
        "without headphone",
        "without hp eq",
        "without hptf",
        "not headphone compensated",
        "uncompensated headphone",
    ];
    if text.split(['.', ',', ';', ':', '!', '?']).any(|clause| {
        baked.iter().any(|phrase| has_phrase(clause, phrase))
            && !negated.iter().any(|phrase| has_phrase(clause, phrase))
    }) {
        return BrirCompensation::BakedIn;
    }
    if ["blocked ear", "blocked-ear", "blocked canal"]
        .into_iter()
        .any(|phrase| has_phrase(&text, phrase))
    {
        return BrirCompensation::Uncompensated(ReferencePlane::BlockedEarCanal);
    }
    if ["eardrum", "drp", "tympanic", "5128"]
        .into_iter()
        .any(|phrase| has_phrase(&text, phrase))
    {
        return BrirCompensation::Uncompensated(ReferencePlane::Eardrum);
    }
    if ["free field", "free-field"]
        .into_iter()
        .any(|phrase| has_phrase(&text, phrase))
    {
        return BrirCompensation::Uncompensated(ReferencePlane::FreeField);
    }
    if ["diffuse field", "diffuse-field", "ku100", "ku 100", "wdr"]
        .into_iter()
        .any(|phrase| has_phrase(&text, phrase))
    {
        return BrirCompensation::Uncompensated(ReferencePlane::DiffuseField);
    }
    BrirCompensation::Unknown
}

fn classify_sofa(room: &RoomProfile) -> BrirCompensation {
    classify_provenance(&room.metadata().provenance)
}

fn invalid(reason: impl std::fmt::Display) -> BinauralError {
    BinauralError::BrirLoadFailed(reason.to_string())
}

fn valid_trim(trim: Option<f32>) -> Result<()> {
    if trim.is_some_and(|t| !t.is_finite() || t < 0.) {
        return Err(invalid("Invalid BRIR decay trim"));
    }
    Ok(())
}

fn budget(remaining: &mut usize, samples: usize) -> Result<()> {
    *remaining = remaining
        .checked_sub(samples)
        .ok_or_else(|| invalid("Decoded BRIR exceeds 128 MiB"))?;
    Ok(())
}

// The same guard is used for the integer and fractional paths in a file.
// A causal windowed sinc prevents tap zero from losing its pre-ringing.
fn delayed(row: RoomResponse<'_>, guard: usize, remaining: &mut usize) -> Result<Vec<f32>> {
    // RoomProfile has already applied one shared shift to negative delays.
    // Preserve any nonnegative common pre-delay until the head trim below.
    let delay = row.delay_samples;
    if !delay.is_finite() || delay < 0. {
        return Err(invalid(
            "BRIR delay remains negative after common alignment",
        ));
    }
    let start = delay.floor() as usize;
    let fraction = delay.fract();
    let length = start
        .checked_add(row.samples.len())
        .and_then(|n| n.checked_add(2 * guard))
        .ok_or_else(|| invalid("BRIR response length overflow"))?;
    budget(remaining, length)?;
    let mut output = vec![0.; length];
    if fraction == 0. {
        output[start + guard..][..row.samples.len()].copy_from_slice(row.samples);
    } else {
        let mut kernel = [0.; 2 * HALF + 1];
        for (i, h) in kernel.iter_mut().enumerate() {
            let x = PI * (i as f64 - HALF as f64 - fraction);
            let w = x / HALF as f64;
            if w.abs() <= PI {
                *h = (0.42 + 0.5 * w.cos() + 0.08 * (2. * w).cos()) * x.sin() / x;
            }
        }
        let dc = kernel.iter().sum::<f64>();
        for (i, y) in output[start..].iter_mut().enumerate() {
            let lo = i.saturating_sub(2 * HALF);
            let hi = (i + 1).min(row.samples.len());
            let mut sum = 0.;
            for (k, &v) in row.samples[lo..hi].iter().enumerate() {
                sum += f64::from(v) * kernel[i - (lo + k)];
            }
            *y = (sum / dc) as f32;
        }
    }
    Ok(output)
}

impl PreparedBrir {
    pub(crate) fn column_onset(&self, index: usize) -> Option<usize> {
        let entry = self.emitters.get(index)?;
        match self.column_onsets.get(index) {
            Some(&(m, e, t)) if (m, e) == (entry.measurement, entry.emitter) => Some(t),
            // A caller may extend or reorder a synthetic speaker set.
            _ => column_arrival(&entry.ir),
        }
    }

    /// Return a passive DRR estimate for the complete prepared profile.
    ///
    /// This walks the already-loaded response on the control/background side.
    /// It has no connection to the audio callback and does not alter the
    /// response or any renderer state. Per-emitter onset markers are retained
    /// so a directional set with different propagation times is not biased by
    /// the earliest column in the file.
    pub fn drr_telemetry(&self) -> DrrTelemetry {
        self.drr_telemetry_with_window(DEFAULT_DRR_DIRECT_WINDOW_FRAMES)
    }

    /// As [`PreparedBrir::drr_telemetry`], with an explicit direct-arrival
    /// window useful for offline validation fixtures.
    pub fn drr_telemetry_with_window(&self, direct_window_frames: usize) -> DrrTelemetry {
        let window = direct_window_frames.max(1);
        let mut direct = 0.;
        let mut reverberant = 0.;
        for (index, emitter) in self.emitters.iter().enumerate() {
            let onset = self.column_onset(index).unwrap_or(self.onset);
            let estimate = estimate_drr(&emitter.ir, onset, window);
            direct += estimate.direct_power;
            reverberant += estimate.reverberant_power;
        }
        DrrTelemetry::from_power(direct, reverberant, window)
    }

    pub fn load(path: &str, decay_trim_s: Option<f32>) -> Result<Self> {
        valid_trim(decay_trim_s)?;
        let bytes = ProfileKind::Brir.read(path).map_err(invalid)?;
        Self::from_file_bytes(path, bytes, decay_trim_s)
    }

    /// Use the same approved handle for format selection and decoding.
    pub fn from_file_bytes(path: &str, bytes: Vec<u8>, decay_trim_s: Option<f32>) -> Result<Self> {
        ProfileKind::Brir.validate(path).map_err(invalid)?;
        let wav = path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("wav"));
        if bytes.starts_with(b"RIFF") != wav {
            return Err(invalid("Room file content does not match its extension"));
        }
        Self::from_bytes(bytes, decay_trim_s)
    }

    pub fn from_bytes(bytes: Vec<u8>, decay_trim_s: Option<f32>) -> Result<Self> {
        valid_trim(decay_trim_s)?;
        if bytes.starts_with(b"RIFF") {
            let mut result = Self::from_emitters(wav::read(&bytes)?, decay_trim_s)?;
            result.wav_layout = true;
            return Ok(result);
        }
        let room = RoomProfile::from_bytes(bytes).map_err(|e| match e {
            BinauralError::SofaLoadFailed(reason) => invalid(reason),
            _ => invalid("Invalid room SOFA"),
        })?;
        Self::from_room(&room, decay_trim_s)
    }

    pub fn from_room(room: &RoomProfile, decay_trim_s: Option<f32>) -> Result<Self> {
        valid_trim(decay_trim_s)?;
        let count = room.metadata().emitters;
        let rows = room.measurements().len();
        let fractional = (0..rows).any(|m| {
            (0..count).any(|e| {
                (0..2).any(|r| {
                    room.response(m, r, e)
                        .is_some_and(|ir| ir.delay_samples.fract() != 0.)
                })
            })
        });
        let guard = if fractional { HALF } else { 0 };
        let mut remaining = MAX_VALUES;
        let mut emitters = Vec::with_capacity(rows * count);
        for measurement in 0..rows {
            for emitter in 0..count {
                let [front, left, up] = room
                    .emitter_relative_m(measurement, emitter)
                    .ok_or_else(|| invalid("Missing room direction"))?
                    .map(f64::from);
                let mut read = |ear| {
                    let row = room
                        .response(measurement, ear, emitter)
                        .ok_or_else(|| invalid("Missing room ear"))?;
                    delayed(row, guard, &mut remaining)
                };
                emitters.push(BrirEmitter {
                    direction: [-left, up, -front],
                    ir: [read(0)?, read(1)?],
                    measurement,
                    emitter,
                });
            }
        }
        let mut result = Self::prepare(emitters, decay_trim_s, Some(room), guard)?;
        result.origin_shift_samples = guard as f64 + room.metadata().delay_origin_shift_samples;
        result.measurements = room.measurements().to_vec();
        Ok(result)
    }

    /// Raw filters are already at scene rate. The same time and energy rules
    /// apply to imported data and synthetic direct-convolution fixtures.
    pub fn from_emitters(emitters: Vec<BrirEmitter>, decay_trim_s: Option<f32>) -> Result<Self> {
        Self::prepare(emitters, decay_trim_s, None, 0)
    }

    fn prepare(
        mut emitters: Vec<BrirEmitter>,
        decay_trim_s: Option<f32>,
        room: Option<&RoomProfile>,
        guard: usize,
    ) -> Result<Self> {
        valid_trim(decay_trim_s)?;
        if emitters.is_empty() || emitters.len() > 32_768 {
            return Err(invalid("Empty or oversized BRIR set"));
        }
        let mut remaining = MAX_VALUES;
        let mut first = usize::MAX;
        let mut latest = Vec::with_capacity(emitters.len());
        let mut column_onsets = Vec::with_capacity(emitters.len());
        for source in &mut emitters {
            let [x, y, z] = source.direction;
            let radius = x.hypot(y).hypot(z);
            if !radius.is_finite() || radius < 1e-7 {
                return Err(invalid("Missing or invalid BRIR direction"));
            }
            source.direction = source.direction.map(|v| v / radius);
            let mut column = usize::MAX;
            let mut arrival = None;
            for (index, ear) in source.ir.iter().enumerate() {
                budget(&mut remaining, ear.len())?;
                if ear.is_empty() || ear.iter().any(|x| !x.is_finite() || x.abs() >= 1e6) {
                    return Err(invalid("Empty or invalid BRIR samples"));
                }
                // Identify SOFA attacks before the fractional-delay filter.
                // Its pre-ringing is not an earlier direct arrival.
                let detected = if let Some(sofa) = room {
                    let row = sofa
                        .response(source.measurement, index, source.emitter)
                        .ok_or_else(|| invalid("Missing SOFA arrival reference"))?;
                    decay::arrival(row.samples).map(|n| n + guard + row.delay_samples as usize)
                } else {
                    decay::arrival(ear)
                };
                if let Some(index) = detected {
                    first = first.min(index);
                    column = column.min(index);
                    arrival = Some(arrival.map_or(index, |v: usize| v.max(index)));
                }
            }
            latest.push(arrival.ok_or_else(|| invalid("Silent BRIR emitter"))?);
            column_onsets.push((source.measurement, source.emitter, column));
        }
        let removed_frames = first.saturating_sub(decay::PRE_ROLL);
        let onset = first - removed_frames;
        for (_, _, column) in &mut column_onsets {
            *column -= removed_frames;
        }
        let mut decay = Vec::with_capacity(emitters.len());
        let mut energy = 0.;
        for (source, last) in emitters.iter_mut().zip(latest) {
            for ear in &mut source.ir {
                ear.drain(..removed_frames.min(ear.len()));
                if ear.is_empty() {
                    ear.push(0.);
                }
                // Reach unity before the first arrival's entire sinc support.
                if removed_frames > 0 {
                    let fade = onset.saturating_sub(guard);
                    for (i, x) in ear.iter_mut().take(fade).enumerate() {
                        *x *= (0.5 - 0.5 * (PI * i as f64 / fade as f64).cos()) as f32;
                    }
                }
            }
            let (power, fit) = decay::shape(&mut source.ir, last - removed_frames, decay_trim_s);
            energy += power;
            decay.push(fit);
        }
        if !energy.is_finite() || energy <= 1e-20 {
            return Err(invalid("No usable BRIR energy"));
        }
        let gain = (emitters.len() as f64 / energy)
            .sqrt()
            .min(10_f64.powf(6. / 20.)) as f32;
        let mut absolute = [0_f64; 2];
        for source in &mut emitters {
            for (ear, sum) in source.ir.iter_mut().zip(&mut absolute) {
                for sample in ear {
                    *sample *= gain;
                    *sum += f64::from(*sample).abs();
                }
            }
        }
        // Bound overflow for the actual scene peak, rather than rejecting a
        // long diffuse response for exceeding the output EQ's L1 limit.
        let peak = f64::from(MAX_PCM)
            * (MAX_SCENE_OBJECTS as f64 * f64::from(MAX_GAIN) + MAX_BED_CHANNELS as f64);
        if absolute
            .iter()
            .any(|&v| !v.is_finite() || v * peak > f64::from(ROOM_OUTPUT_LIMIT))
        {
            return Err(invalid("Unsafe BRIR matrix gain"));
        }
        let compensation = room.map_or(BrirCompensation::Unknown, classify_sofa);
        Ok(Self {
            emitters,
            measurements: Vec::new(),
            wav_layout: false,
            onset,
            column_onsets,
            removed_frames,
            origin_shift_samples: 0.,
            gain,
            decay,
            compensation,
        })
    }
}

/// An input is ready as soon as either ear has a credible direct arrival.
pub(crate) fn column_arrival(ears: &[Vec<f32>; 2]) -> Option<usize> {
    ears.iter().filter_map(|ear| decay::arrival(ear)).min()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sofa::Provenance;

    fn with_comment(comment: &str) -> Provenance {
        Provenance {
            comment: Some(comment.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn compensation_classification_is_conservative() {
        assert_eq!(
            classify_provenance(&with_comment("WDR KU100 uncompensated diffuse field")),
            BrirCompensation::Uncompensated(ReferencePlane::DiffuseField)
        );
        assert_eq!(
            classify_provenance(&with_comment("headphone compensated Impulcifer")),
            BrirCompensation::BakedIn
        );
        assert_eq!(
            classify_provenance(&with_comment("KU 100 diffuse-field compensated")),
            BrirCompensation::Uncompensated(ReferencePlane::DiffuseField)
        );
        assert_eq!(
            classify_provenance(&with_comment("free-field compensated")),
            BrirCompensation::Uncompensated(ReferencePlane::FreeField)
        );
        assert_eq!(
            classify_provenance(&with_comment("eardrum DRP 5128")),
            BrirCompensation::Uncompensated(ReferencePlane::Eardrum)
        );
        assert_eq!(
            classify_provenance(&with_comment("no headphone eq")),
            BrirCompensation::Unknown
        );
        assert_eq!(
            classify_provenance(&with_comment("uncompensated room, headphone eq applied")),
            BrirCompensation::BakedIn
        );
        assert_eq!(
            classify_provenance(&with_comment("uncompensated")),
            BrirCompensation::Unknown
        );
        assert_eq!(
            classify_provenance(&with_comment("KU100, headphone compensated")),
            BrirCompensation::BakedIn
        );
        assert_eq!(
            classify_provenance(&with_comment("KU100, no headphone compensation")),
            BrirCompensation::Uncompensated(ReferencePlane::DiffuseField)
        );
        assert_eq!(
            classify_provenance(&with_comment("unblocked ear")),
            BrirCompensation::Unknown
        );
        assert_eq!(
            classify_provenance(&with_comment(
                "without headphone compensation, blocked ear canal"
            )),
            BrirCompensation::Uncompensated(ReferencePlane::BlockedEarCanal)
        );
        assert_eq!(
            classify_provenance(&Provenance::default()),
            BrirCompensation::Unknown
        );
    }

    #[test]
    fn passive_drr_uses_a_read_only_direct_arrival_window() {
        let ears = [
            {
                let mut samples = vec![0.; 32];
                samples[2] = 1.;
                samples[20] = 0.5;
                samples
            },
            {
                let mut samples = vec![0.; 32];
                samples[3] = 1.;
                samples[20] = 0.5;
                samples
            },
        ];
        let before = ears.clone();
        let telemetry = estimate_drr(&ears, 2, 8);
        assert!(telemetry.valid);
        assert!((telemetry.drr_db - 6.0206).abs() < 0.01);
        assert_eq!(ears, before);
        assert_eq!(telemetry.direct_window_frames, 8);
    }

    #[test]
    fn passive_drr_marks_silence_invalid_and_clamps_anechoic_profiles() {
        let silence = [vec![0.; 16], vec![0.; 16]];
        assert!(!estimate_drr(&silence, 0, 8).valid);
        let impulse = [
            {
                let mut samples = vec![0.; 16];
                samples[0] = 1.;
                samples
            },
            {
                let mut samples = vec![0.; 16];
                samples[0] = 1.;
                samples
            },
        ];
        let telemetry = estimate_drr(&impulse, 0, 8);
        assert!(telemetry.valid);
        assert_eq!(telemetry.drr_db, 120.);
    }
}
