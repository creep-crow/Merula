//! Load-time sample-rate conversion. Data.Delay is separate from the IR.
use super::{Result, invalid};
use crate::SAMPLE_RATE_HZ;
use rubato::{
    Fft, FixedSync, Resampler, WindowFunction, audioadapter_buffers::direct::SequentialSlice,
};

pub(super) fn output_frames(input: usize, rate: u32) -> usize {
    // All lengths and rates have already been bounded by the container reader.
    (input * SAMPLE_RATE_HZ as usize).div_ceil(rate as usize)
}

pub(super) fn delay_samples(delay: f64, rate: u32) -> Result<f64> {
    let scaled = delay * f64::from(SAMPLE_RATE_HZ) / f64::from(rate);
    if !scaled.is_finite() || scaled.abs() > 10. * f64::from(SAMPLE_RATE_HZ) {
        return Err(invalid("Data.Delay exceeds ten seconds or is not finite"));
    }
    Ok(scaled)
}

pub(super) const MIN_RATE: u32 = 8_000;
pub(super) const MAX_RATE: u32 = 192_000;

/// Bound memory even for files with a distinct, relatively prime rate
/// at every measurement. The two common FFT converters retain their
/// original plans. All other rates share a single band-limited kernel.
#[derive(Default)]
pub(super) struct Converter {
    from_44: Option<Fft<f32>>,
    from_96: Option<Fft<f32>>,
    arbitrary: Option<Sinc>,
    scratch: Vec<f32>,
}

// Both the support and the cutoff are expressed in samples of the slower
// clock. The table is independent of rate and linear interpolation keeps
// the fractional phase continuous. No large rational-LCM FFT is required.
const LOBES: usize = 96;
const RESOLUTION: usize = 1024;
struct Sinc(Vec<f64>);

/// Source frames on each side of a low-rate HRIR, for DTF estimation only.
/// In an upsampled filter the pre-ringing of an arrival at tap zero is long
/// enough to bias the interaural phase if cropped. A common offset cancels
/// from both magnitudes and cross-correlation. Never extend the file budget.
pub(super) fn hrir_guard(input: usize, rate: u32, capacity: usize) -> usize {
    // Pad both sides of every converted HRIR. The old low-rate-only guard
    // left 44.1/96 kHz FFT conversion without a zero edge, allowing the
    // resampler tail to fold into the measured taps.
    if rate == SAMPLE_RATE_HZ {
        return 0;
    }
    let max_input = capacity * rate as usize / SAMPLE_RATE_HZ as usize;
    (max_input.saturating_sub(input) / 2).min(LOBES)
}

impl Sinc {
    fn new() -> Self {
        use std::f64::consts::PI;
        const CUTOFF: f64 = 0.95;
        let values = (0..=LOBES * RESOLUTION)
            .map(|i| {
                if i == 0 {
                    return CUTOFF;
                }
                let phase = PI * i as f64 / RESOLUTION as f64;
                let t = phase / LOBES as f64;
                let window = 0.35875
                    + 0.48829 * t.cos()
                    + 0.14128 * (2. * t).cos()
                    + 0.01168 * (3. * t).cos();
                window * (CUTOFF * phase).sin() / phase
            })
            .collect();
        Self(values)
    }

    fn process(&self, ir: &[f32], rate: u32, out: &mut [f32]) {
        let input = rate as usize;
        let output = SAMPLE_RATE_HZ as usize;
        let high = input.max(output);
        let half = LOBES * high;
        // Include Fin/Fout for a discrete impulse response. With a decimator
        // this cancels the usual Fout/Fin factor of its anti-aliasing kernel.
        let gain = input as f64 / high as f64;
        let phase = RESOLUTION as f64 / high as f64;
        for (j, dst) in out.iter_mut().enumerate() {
            let centre = j * input;
            let lo = centre.saturating_sub(half).div_ceil(output);
            let hi = ((centre + half) / output + 1).min(ir.len());
            let mut sum = 0.;
            for (i, &sample) in ir[lo..hi].iter().enumerate() {
                let x = centre.abs_diff((lo + i) * output) as f64 * phase;
                let k = (x as usize).min(self.0.len() - 2);
                let w = self.0[k] + (x - k as f64) * (self.0[k + 1] - self.0[k]);
                sum += f64::from(sample) * w;
            }
            *dst = (sum * gain) as f32;
        }
    }
}

impl Converter {
    pub(super) fn convert(&mut self, ir: &[f32], rate: u32, out: &mut [f32]) -> Result<()> {
        if !(MIN_RATE..=MAX_RATE).contains(&rate) || output_frames(ir.len(), rate) != out.len() {
            return Err(invalid("Unsupported Data.SamplingRate or output length"));
        }
        let Self {
            from_44,
            from_96,
            arbitrary,
            scratch,
        } = self;
        let slot = match rate {
            SAMPLE_RATE_HZ => {
                out.copy_from_slice(ir);
                return Ok(());
            }
            44_100 => from_44,
            96_000 => from_96,
            _ => {
                arbitrary
                    .get_or_insert_with(Sinc::new)
                    .process(ir, rate, out);
                return Ok(());
            }
        };
        if slot.is_none() {
            *slot = Some(
                Fft::new_custom(
                    rate as usize,
                    SAMPLE_RATE_HZ as usize,
                    512,
                    1,
                    1,
                    WindowFunction::BlackmanHarris2,
                    FixedSync::Both,
                )
                .map_err(invalid)?,
            );
        }
        let plan = slot.as_mut().unwrap();
        plan.reset();
        let needed = plan.process_all_needed_output_len(ir.len());
        if scratch.len() < needed {
            scratch.resize(needed, 0.);
        }
        let input = SequentialSlice::new(ir, 1, ir.len()).map_err(invalid)?;
        let mut output =
            SequentialSlice::new_mut(&mut scratch[..needed], 1, needed).map_err(invalid)?;
        let (_, produced) = plan
            .process_all_into_buffer(&input, &mut output, ir.len(), None)
            .map_err(invalid)?;
        // Compute the expected duration with integers. Floating-point ceil in
        // process_all_into_buffer can produce one extra frame at an exact ratio boundary.
        let frames = scratch
            .get(..produced)
            .and_then(|converted| converted.get(..out.len()))
            .ok_or_else(|| invalid("Short resampled IR"))?;
        // Resampling a discrete filter as a waveform changes its DC gain by
        // Fout/Fin. Compensate without normalizing away measured ear differences.
        let gain = rate as f32 / SAMPLE_RATE_HZ as f32;
        for (dst, &value) in out.iter_mut().zip(frames) {
            *dst = value * gain;
        }
        Ok(())
    }
}
