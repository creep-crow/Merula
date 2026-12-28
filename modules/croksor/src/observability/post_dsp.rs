//! Per-pipeline sample peaks at the native DSP handoff, before device processing.
use super::Pipeline;
use nsp_binaural::Snapshot;
use std::{ffi::c_void, panic::catch_unwind, sync::atomic::AtomicU64};

const WINDOW: usize = 4_800; // 100 ms at the 48 kHz processing rate.
const EMPTY: [u64; 4] = [0; 4];

/// Share the existing pipeline progress allocation. The render thread only
/// advances render_bytes. The output writer is the sole snapshot publisher.
pub(super) struct Progress {
    pub(super) render_bytes: AtomicU64,
    levels: Snapshot<4>,
}

#[repr(C)]
#[derive(Default, Debug, PartialEq)]
pub struct PostDspLevels {
    pub frames: u64,
    pub over_frames: u64,
    pub peak: f32,
    pub max_peak: f32,
}

impl Progress {
    pub(super) fn new() -> Self {
        Self {
            render_bytes: AtomicU64::new(0),
            levels: Snapshot::new(EMPTY),
        }
    }

    pub(super) fn meter(&self, native: bool) -> Meter<'_> {
        Meter {
            target: native.then_some(&self.levels),
            totals: PostDspLevels::default(),
            filled: 0,
        }
    }

    pub(super) fn read(&self) -> Option<PostDspLevels> {
        let [frames, over_frames, peak, max_peak] = self.levels.read()?;
        (frames != 0).then_some(PostDspLevels {
            frames,
            over_frames,
            peak: f32::from_bits(peak as u32),
            max_peak: f32::from_bits(max_peak as u32),
        })
    }
}

pub(super) struct Meter<'a> {
    target: Option<&'a Snapshot<4>>,
    totals: PostDspLevels,
    filled: usize,
}

// Signless IEEE-754 bit patterns sort by magnitude and put every NaN and
// infinity above the largest finite value. Count each linked frame once.
fn scan(samples: &[f32], channels: usize) -> (u32, u32) {
    fn magnitude(v: f32) -> u32 {
        v.to_bits() & 0x7fff_ffff
    }
    fn reduce(peaks: impl Iterator<Item = u32>) -> (u32, u32) {
        peaks.fold((0, 0), |(peak, over), v| {
            (peak.max(v), over + u32::from(v > 1.0f32.to_bits()))
        })
    }
    if channels == 2 {
        let (stereo, _) = samples.as_chunks::<2>();
        reduce(stereo.iter().map(|&[l, r]| magnitude(l).max(magnitude(r))))
    } else {
        reduce(
            samples
                .chunks_exact(channels)
                .map(|row| row.iter().copied().map(magnitude).max().unwrap_or(0)),
        )
    }
}

impl Meter<'_> {
    /// The writer passes exactly the initialized interleaved frames, including
    /// short renderer and DSP tails. Never inspect a recycled block's spare area.
    pub(super) fn observe(&mut self, mut pcm: &[f32], channels: usize) {
        let Some(target) = self.target else {
            return;
        };
        if channels == 0 || !pcm.len().is_multiple_of(channels) {
            target.publish(EMPTY);
            self.target = None;
            return;
        }
        while !pcm.is_empty() {
            let frames = (pcm.len() / channels).min(WINDOW - self.filled);
            let (part, rest) = pcm.split_at(frames * channels);
            let (bits, over) = scan(part, channels);
            if bits > f32::MAX.to_bits() {
                // A session maximum is no longer meaningful. Revoke the old
                // reading as well, without touching the underlying audio.
                target.publish(EMPTY);
                self.target = None;
                return;
            }
            self.totals.frames += frames as u64;
            self.totals.over_frames += u64::from(over);
            self.totals.peak = self.totals.peak.max(f32::from_bits(bits));
            self.filled += frames;
            if self.filled == WINDOW {
                self.flush();
            }
            pcm = rest;
        }
    }

    /// At EOF publish a partial last window. Exact boundaries retain the
    /// complete window and a pipeline that never ran has no reading.
    pub(super) fn flush(&mut self) {
        if self.filled == 0 {
            return;
        }
        if let Some(target) = self.target {
            let v = &mut self.totals;
            v.max_peak = v.max_peak.max(v.peak);
            target.publish([
                v.frames,
                v.over_frames,
                u64::from(v.peak.to_bits()),
                u64::from(v.max_peak.to_bits()),
            ]);
            v.peak = 0.;
            self.filled = 0;
        }
    }
}

/// Non-RT query on a live handle, serialized with finish and destroy. The
/// output is unchanged if no complete snapshot can be read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nsp_pipeline_post_dsp_levels_v1(
    handle: *mut c_void,
    out: *mut PostDspLevels,
) -> i32 {
    catch_unwind(|| {
        let p = handle.cast::<Pipeline>();
        if p.is_null() || !p.is_aligned() || out.is_null() || !out.is_aligned() {
            return -1;
        }
        let Some(levels) = (unsafe { &*p }).progress.read() else {
            return -1;
        };
        unsafe { out.write(levels) };
        0
    })
    .unwrap_or(-1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};

    #[test]
    fn wire_layout_and_absent_measurements() {
        assert_eq!(size_of::<PostDspLevels>(), 24);
        assert_eq!(align_of::<PostDspLevels>(), 8);
        assert_eq!(offset_of!(PostDspLevels, frames), 0);
        assert_eq!(offset_of!(PostDspLevels, over_frames), 8);
        assert_eq!(offset_of!(PostDspLevels, peak), 16);
        assert_eq!(offset_of!(PostDspLevels, max_peak), 20);
        let p = Progress::new();
        p.meter(true).flush();
        assert!(p.read().is_none());
        let mut disabled = p.meter(false);
        disabled.observe(&[1.5; WINDOW * 2], 2);
        disabled.flush();
        assert!(p.read().is_none());
    }

    #[test]
    fn split_windows_and_short_tail_count_linked_frames_exactly_once() {
        for ch in [2, 8, 12, 16, 32] {
            let p = Progress::new();
            let mut meter = p.meter(true);
            let mut samples = vec![0.; (WINDOW + 1) * ch];
            samples[0..2].copy_from_slice(&[-1., 1.]);
            samples[ch..2 * ch].fill(1.25);
            samples[3 * ch - 1] = -1.0f32.next_up();
            samples[WINDOW * ch - 1] = -2.;
            samples[WINDOW * ch] = -0.5;
            let (a, b) = samples.split_at((WINDOW - 1) * ch);
            meter.observe(a, ch);
            assert!(p.read().is_none());
            meter.observe(b, ch);
            assert_eq!(
                p.read().unwrap(),
                PostDspLevels {
                    frames: WINDOW as u64,
                    over_frames: 3,
                    peak: 2.,
                    max_peak: 2.,
                }
            );
            meter.observe(&vec![0.; (WINDOW - 1) * ch], ch);
            assert_eq!(
                p.read().unwrap(),
                PostDspLevels {
                    frames: 2 * WINDOW as u64,
                    over_frames: 3,
                    peak: 0.5,
                    max_peak: 2.,
                }
            );
            meter.observe(&vec![0.; WINDOW * ch], ch);
            meter.flush();
            assert_eq!(
                p.read().unwrap(),
                PostDspLevels {
                    frames: 3 * WINDOW as u64,
                    over_frames: 3,
                    peak: 0.,
                    max_peak: 2.,
                }
            );
            meter.observe(&vec![3.; 17 * ch], ch);
            assert_eq!(p.read().unwrap().peak, 0.);
            meter.flush();
            assert_eq!(
                p.read().unwrap(),
                PostDspLevels {
                    frames: 3 * WINDOW as u64 + 17,
                    over_frames: 20,
                    peak: 3.,
                    max_peak: 3.,
                }
            );
        }
    }

    #[test]
    fn nonfinite_samples_revoke_previous_readings_even_at_eof() {
        for ch in [2, 12] {
            for bad in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN, -f32::NAN] {
                let p = Progress::new();
                let mut meter = p.meter(true);
                let mut samples = vec![0.25; WINDOW * ch];
                meter.observe(&samples, ch);
                assert_eq!(p.read().unwrap().peak, 0.25);
                samples[2 * ch - 1] = bad;
                meter.observe(&samples[..3 * ch], ch);
                assert!(p.read().is_none());
                samples.fill(0.);
                meter.observe(&samples, ch);
                meter.flush();
                assert!(p.read().is_none());
            }
        }
    }

    #[test]
    fn concurrent_queries_never_mix_windows() {
        let p = Progress::new();
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                let mut meter = p.meter(true);
                let mut samples = [0.; WINDOW * 2];
                for i in 1..=1024 {
                    samples[0] = (i + 1) as f32;
                    meter.observe(&samples, 2);
                }
            });
            while !writer.is_finished() {
                if let Some(v) = p.read() {
                    assert_eq!(v.frames, v.over_frames * WINDOW as u64);
                    assert_eq!(v.peak, (v.over_frames + 1) as f32);
                    assert_eq!(v.max_peak, v.peak);
                }
                std::thread::yield_now();
            }
        });
        assert_eq!(p.read().unwrap().over_frames, 1024);
    }
}
