//! Streaming M-input, two-ear non-uniform partitioned overlap-save convolution.
//!
//! Taps 0..64 use a transposed FIR. The 64-sample FFT tier starts at tap
//! 64 and is due as soon as its input hop closes. The 512 and 4096 tiers
//! start at 1024 and 8192 respectively: after capturing a hop each has
//! another whole hop to build its next output. A fixed schedule spreads
//! the transforms and spectral products over those 8 or 64 head advances.
//! No alignment between host callbacks and FFT hops is required.

use crate::SPATIAL_SCALE as SCALE;
use nsp_vector::Dispatch;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex, num_complex::Complex32};
use std::sync::Arc;

const MAX_HEAD: usize = 64;
#[cfg(test)]
const MID: usize = 512;
const TAIL: usize = 4096;

/// Partition schedules supported by the room convolver.
///
/// 48 kHz hosts normally use the five-smooth 60/480/3840 schedule.  The
/// power-of-two schedule remains available for hosts whose callback cadence
/// is aligned to 64 frames.  Keeping this decision in the prepared object
/// makes the choice deterministic and prevents a callback from changing the
/// FFT topology halfway through a room lifetime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Schedule {
    FiveSmooth60,
    PowerOfTwo64,
}

impl Schedule {
    pub const fn for_block(block_frames: usize) -> Self {
        if block_frames != 0 && block_frames.is_multiple_of(60) {
            Self::FiveSmooth60
        } else if block_frames != 0 && block_frames.is_multiple_of(64) {
            Self::PowerOfTwo64
        } else {
            // Arbitrary host callbacks retain the established power-of-two
            // kernels.  The schedule is selected once by BrirRoom::new.
            Self::PowerOfTwo64
        }
    }

    pub const fn partitions(self) -> (usize, usize, usize) {
        match self {
            Self::FiveSmooth60 => (60, 480, 3840),
            Self::PowerOfTwo64 => (64, 512, 4096),
        }
    }
}

/// Up to 64 virtual loudspeakers with ten seconds per ear at 48 kHz.
pub const MAX_CHANNELS: usize = 64;
pub const MAX_TAPS: usize = 480_000;

/// Prepared overlap-save geometry for both supported callback schedules.
enum Tiers {
    FiveSmooth {
        short: Option<Tier<60>>,
        middle: Option<Tier<480>>,
        late: Option<Tier<3840>>,
    },
    PowerOfTwo {
        short: Option<Tier<64>>,
        middle: Option<Tier<512>>,
        late: Option<Tier<4096>>,
    },
}

/// Control-thread prepared room FIR. Each input plane feeds both ears.
/// All working storage, including FFT scratch, belongs to this instance.
pub struct Nupols {
    head: Vec<[[f32; 2]; MAX_HEAD]>,
    has_head: bool,
    planes: Vec<[f32; MAX_HEAD]>,
    pending: Vec<[f32; 2]>,
    head_len: usize,
    direct_pos: usize,
    remaining: usize,
    taps: usize,
    input_limit: u32,
    dispatch: Dispatch,
    schedule: Schedule,
    tiers: Tiers,
}

impl Nupols {
    /// Prepare causal filters indexed as [input][ear][tap]. An empty ear
    /// means silence. Responses can have different lengths. Unlike a user
    /// EQ FIR, measured rooms can legitimately have a large L1 norm.
    pub fn new(impulses: &[[Vec<f32>; 2]]) -> Result<Self, &'static str> {
        Self::new_for_block(impulses, 64)
    }

    /// Prepare a room using the callback-aligned schedule selected once at
    /// construction time. Both five-smooth and power-of-two schedules execute
    /// through the active native tier set retained by this object.
    pub fn new_for_block(
        impulses: &[[Vec<f32>; 2]],
        block_frames: usize,
    ) -> Result<Self, &'static str> {
        if impulses.is_empty() || impulses.len() > MAX_CHANNELS {
            return Err("invalid NUPOLS input count");
        }
        let taps = impulses.iter().flatten().map(Vec::len).max().unwrap_or(0);
        if taps == 0 || taps > MAX_TAPS {
            return Err("invalid NUPOLS response length");
        }

        // An unnormalised FFT can grow by its full length. Reserve this
        // factor plus headroom for complex products and intermediate sums.
        // This is an overflow guard, not a loudness adjustment.
        let l1: f64 = impulses
            .iter()
            .flatten()
            .flatten()
            .map(|x| f64::from(x.abs()))
            .sum();
        if !l1.is_finite() || l1 > f64::from(f32::MAX) / MAX_CHANNELS as f64 {
            return Err("non-finite or overflowing NUPOLS response");
        }
        let bound = f64::from(f32::MAX)
            / (MAX_CHANNELS as f64 * (TAIL * 2) as f64 * l1.max(1.) * f64::from(SCALE));
        let schedule = Schedule::for_block(block_frames);
        let head_len = match schedule {
            Schedule::FiveSmooth60 => 60,
            Schedule::PowerOfTwo64 => MAX_HEAD,
        };
        let mut head = vec![[[0.; 2]; MAX_HEAD]; impulses.len()];
        let mut has_head = false;
        for (dst, pair) in head.iter_mut().zip(impulses) {
            for (ear, h) in pair.iter().enumerate() {
                for (sample, &tap) in dst[..head_len].iter_mut().zip(h) {
                    sample[ear] = tap;
                    has_head |= tap != 0.;
                }
            }
        }
        let tiers = match schedule {
            Schedule::FiveSmooth60 => Tiers::FiveSmooth {
                short: Tier::<60>::new(impulses, 60, taps.min(960), 60)?,
                middle: Tier::<480>::new(impulses, 960, taps.min(7680), 60)?,
                late: Tier::<3840>::new(impulses, 7680, taps, 60)?,
            },
            Schedule::PowerOfTwo64 => Tiers::PowerOfTwo {
                short: Tier::<64>::new(impulses, 64, taps.min(1024), 64)?,
                middle: Tier::<512>::new(impulses, 1024, taps.min(8192), 64)?,
                late: Tier::<4096>::new(impulses, 8192, taps, 64)?,
            },
        };
        Ok(Self {
            head,
            has_head,
            direct_pos: 0,
            remaining: 0,
            taps,
            input_limit: (bound as f32).to_bits(),
            dispatch: Dispatch::default(),
            head_len,
            planes: vec![[0.; MAX_HEAD]; impulses.len()],
            pending: vec![[0.; 2]; head_len * 2],
            schedule,
            tiers,
        })
    }

    pub const fn schedule(&self) -> Schedule {
        self.schedule
    }

    pub fn tier_lengths(&self) -> (usize, usize, usize) {
        match &self.tiers {
            Tiers::FiveSmooth {
                short,
                middle,
                late,
            } => (
                short.as_ref().map_or(0, |_| 60),
                middle.as_ref().map_or(0, |_| 480),
                late.as_ref().map_or(0, |_| 3840),
            ),
            Tiers::PowerOfTwo {
                short,
                middle,
                late,
            } => (
                short.as_ref().map_or(0, |_| 64),
                middle.as_ref().map_or(0, |_| 512),
                late.as_ref().map_or(0, |_| 4096),
            ),
        }
    }

    pub fn channels(&self) -> usize {
        self.head.len()
    }

    /// Last possible nonzero lag, in frames.
    pub fn tail_frames(&self) -> usize {
        self.taps - 1
    }

    /// Invalidate the spectral histories without walking the full long IR.
    pub fn reset(&mut self) {
        self.pending.fill([0.; 2]);
        self.direct_pos = 0;
        self.remaining = 0;
        match &mut self.tiers {
            Tiers::FiveSmooth {
                short,
                middle,
                late,
            } => {
                if let Some(t) = short {
                    t.reset();
                }
                if let Some(t) = middle {
                    t.reset();
                }
                if let Some(t) = late {
                    t.reset();
                }
            }
            Tiers::PowerOfTwo {
                short,
                middle,
                late,
            } => {
                if let Some(t) = short {
                    t.reset();
                }
                if let Some(t) = middle {
                    t.reset();
                }
                if let Some(t) = late {
                    t.reset();
                }
            }
        }
    }

    fn valid_inputs<T: AsRef<[f32]>>(&self, inputs: &[T], frames: usize) -> bool {
        inputs.len() == self.channels()
            && !inputs.iter().any(|x| {
                let x = x.as_ref();
                x.len() < frames
                    || !x[..frames]
                        .iter()
                        .fold(true, |ok, v| ok & (v.abs().to_bits() <= self.input_limit))
            })
    }

    /// Consume exactly output.len() samples of each plane and overwrite the
    /// stereo output. Invalid inputs leave the output and history untouched.
    pub fn process(&mut self, inputs: &[&[f32]], output: &mut [[f32; 2]]) -> bool {
        if !self.valid_inputs(inputs, output.len()) {
            return false;
        }
        self.render(inputs, output)
    }

    /// Same as process, for a host with reusable, possibly larger planes.
    pub fn process_planar(&mut self, inputs: &[Vec<f32>], output: &mut [[f32; 2]]) -> bool {
        if !self.valid_inputs(inputs, output.len()) {
            return false;
        }
        self.render(inputs, output)
    }

    /// Same as [`Self::process_planar`], fusing the per-sample `input_limit`
    /// check into the scaling pass. Any violation resets filter state and
    /// zeroes `output`.
    pub(crate) fn process_planar_fused(
        &mut self,
        inputs: &[Vec<f32>],
        output: &mut [[f32; 2]],
    ) -> bool {
        if inputs.len() != self.channels() || inputs.iter().any(|x| x.len() < output.len()) {
            self.reset();
            output.fill([0.; 2]);
            return false;
        }
        self.render(inputs, output)
    }

    fn render<T: AsRef<[f32]>>(&mut self, inputs: &[T], output: &mut [[f32; 2]]) -> bool {
        let mut start = 0;
        while start < output.len() {
            let n = (self.head_len - self.direct_pos).min(output.len() - start);
            let block = &mut output[start..start + n];
            // Apply the spatial buses' working gain once. Track both the
            // active frames for exact drains and the active FFT planes.
            let mut active = 0_u64;
            let mut live = 0_u64;
            let mut within_limit = true;
            for (c, (plane, x)) in self.planes.iter_mut().zip(inputs).enumerate() {
                let mut mask = 0_u64;
                for (i, &v) in x.as_ref()[start..start + n].iter().enumerate() {
                    let bits = v.abs().to_bits();
                    within_limit &= bits <= self.input_limit;
                    let normal = bits >= f32::MIN_POSITIVE.to_bits();
                    plane[i] = if normal { v * SCALE } else { 0. };
                    mask |= u64::from(normal) << i;
                }
                active |= mask;
                live |= u64::from(mask != 0) << c;
            }
            if !within_limit {
                self.reset();
                output.fill([0.; 2]);
                return false;
            }
            if self.has_head {
                self.dispatch.run(|| {
                    // Sum in sample order, then speaker order. A different split
                    // of the same host data must not change the rounding order.
                    for i in 0..n {
                        let pos = self.direct_pos + i;
                        let target = self.pending[pos..pos + self.head_len].as_flattened_mut();
                        for (input, kernel) in self.planes.iter().zip(&self.head) {
                            let x = input[i];
                            if x != 0. {
                                for (y, h) in target
                                    .iter_mut()
                                    .zip(kernel[..self.head_len].as_flattened())
                                {
                                    *y += x * h;
                                }
                            }
                        }
                    }
                });
                block.copy_from_slice(&self.pending[self.direct_pos..self.direct_pos + n]);
                self.direct_pos += n;
                if self.direct_pos == self.head_len {
                    self.pending.copy_within(self.head_len.., 0);
                    self.pending[self.head_len..].fill([0.; 2]);
                    self.direct_pos = 0;
                }
            } else {
                block.fill([0.; 2]);
                self.direct_pos += n;
                if self.direct_pos == self.head_len {
                    self.direct_pos = 0;
                }
            }
            let ok = match &mut self.tiers {
                Tiers::FiveSmooth {
                    short,
                    middle,
                    late,
                } => {
                    short
                        .as_mut()
                        .is_none_or(|t| t.add(&self.planes, live, block, self.head_len))
                        && middle
                            .as_mut()
                            .is_none_or(|t| t.add(&self.planes, live, block, self.head_len))
                        && late
                            .as_mut()
                            .is_none_or(|t| t.add(&self.planes, live, block, self.head_len))
                }
                Tiers::PowerOfTwo {
                    short,
                    middle,
                    late,
                } => {
                    short
                        .as_mut()
                        .is_none_or(|t| t.add(&self.planes, live, block, self.head_len))
                        && middle
                            .as_mut()
                            .is_none_or(|t| t.add(&self.planes, live, block, self.head_len))
                        && late
                            .as_mut()
                            .is_none_or(|t| t.add(&self.planes, live, block, self.head_len))
                }
            };
            if !ok {
                // A transform failure would invalidate all later spectra.
                self.reset();
                output.fill([0.; 2]);
                return false;
            }
            // FFT roundoff outside the response support must not extend a
            // drain. Honor the same bound after an isolated impulse or pause.
            for (i, pair) in block.iter_mut().enumerate() {
                if active & (1 << i) != 0 {
                    self.remaining = self.taps;
                }
                for v in pair {
                    *v = if self.remaining != 0
                        && v.abs().to_bits() >= (f32::MIN_POSITIVE * SCALE).to_bits()
                    {
                        *v * (1. / SCALE)
                    } else {
                        0.
                    };
                }
                self.remaining = self.remaining.saturating_sub(1);
            }
            start += n;
        }
        true
    }
}

#[derive(Clone, Copy)]
enum Work {
    Forward(usize),
    Product { channel: usize, lag: usize },
    Inverse(usize),
}

struct Input {
    // The active FFT window is [previous | newest]. Capture into the
    // third slot until the last scheduled transform has consumed its pair.
    ring: Vec<f32>,
    // Per partition, split real and imaginary planes including Nyquist.
    history: Vec<f32>,
    filters: [Vec<f32>; 2],
}

struct Tier<const B: usize> {
    inputs: Vec<Input>,
    parts: usize,
    write: usize,
    // Channel masks for the three capture slots and their spectral history.
    live: [u64; 3],
    masks: Vec<u64>,
    pos: usize,
    newest: usize,
    valid: usize,
    jobs: Vec<Work>,
    // Prefix offsets in jobs, one interval per 64 samples of work.
    offsets: Vec<usize>,
    dispatch: Dispatch,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<Complex32>,
    time: Vec<f32>,
    bins: Vec<Complex32>,
    sums: [Vec<f32>; 2],
    // Separate the hop being heard from the one being assembled.
    playing: Vec<[f32; 2]>,
    next: Vec<[f32; 2]>,
    ready: bool,
}

fn split(src: &[Complex32], dst: &mut [f32]) {
    let (real, imag) = dst.split_at_mut(src.len());
    for ((re, im), x) in real.iter_mut().zip(imag).zip(src) {
        *re = x.re;
        *im = x.im;
    }
}

#[inline(always)]
fn mac(sum: &mut [f32], x: &[f32], h: &[f32]) {
    let bins = sum.len() / 2;
    let (sr, si) = sum.split_at_mut(bins);
    let (xr, xi) = x.split_at(bins);
    let (hr, hi) = h.split_at(bins);
    // The slices are all the same length. Keep checks outside the bin loop.
    let xi = &xi[..bins];
    let hi = &hi[..bins];
    for k in 0..bins {
        sr[k] += xr[k] * hr[k] - xi[k] * hi[k];
        si[k] += xr[k] * hi[k] + xi[k] * hr[k];
    }
}

impl<const B: usize> Tier<B> {
    const WIDTH: usize = 2 * (B + 1);

    fn new(
        impulses: &[[Vec<f32>; 2]],
        start: usize,
        end: usize,
        head: usize,
    ) -> Result<Option<Self>, &'static str> {
        if start >= end {
            return Ok(None);
        }
        let parts = (end - start).div_ceil(B);
        let tier_end = start + parts * B;
        let has_nonzero = impulses.iter().any(|pair| {
            pair.iter().any(|response| {
                let slice_end = tier_end.min(response.len());
                start < slice_end && response[start..slice_end].iter().any(|&v| v != 0.)
            })
        });
        if !has_nonzero {
            return Ok(None);
        }
        let mut planner = RealFftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(B * 2);
        let inverse = planner.plan_fft_inverse(B * 2);
        let mut scratch =
            vec![Complex32::default(); forward.get_scratch_len().max(inverse.get_scratch_len())];
        let mut time = vec![0.; B * 2];
        let mut bins = vec![Complex32::default(); B + 1];
        let mut inputs = Vec::with_capacity(impulses.len());
        let mut jobs = Vec::new();
        let storage = Self::WIDTH * parts;
        for (channel, pair) in impulses.iter().enumerate() {
            let channel_active = pair.iter().any(|response| {
                let slice_end = tier_end.min(response.len());
                start < slice_end && response[start..slice_end].iter().any(|&v| v != 0.)
            });
            if !channel_active {
                inputs.push(Input {
                    ring: Vec::new(),
                    history: Vec::new(),
                    filters: [Vec::new(), Vec::new()],
                });
                continue;
            }
            let mut filters = [vec![0.; storage], vec![0.; storage]];
            jobs.push(Work::Forward(channel));
            for lag in 0..parts {
                let from = start + lag * B;
                let pos = lag * Self::WIDTH;
                let mut used = false;
                for (ear, response) in pair.iter().enumerate() {
                    if from >= response.len() {
                        continue;
                    }
                    let h = &response[from..(from + B).min(response.len())];
                    if h.iter().all(|&v| v == 0.) {
                        continue;
                    }
                    used = true;
                    time.fill(0.);
                    for (dst, tap) in time.iter_mut().zip(h) {
                        *dst = tap / (2 * B) as f32;
                    }
                    forward
                        .process_with_scratch(&mut time, &mut bins, &mut scratch)
                        .map_err(|_| "could not transform NUPOLS kernel")?;
                    split(&bins, &mut filters[ear][pos..pos + Self::WIDTH]);
                }
                if used {
                    jobs.push(Work::Product { channel, lag });
                }
            }
            inputs.push(Input {
                ring: vec![0.; B * 3],
                history: vec![0.; storage],
                filters,
            });
        }
        if jobs.is_empty() {
            return Ok(None);
        }
        jobs.extend([Work::Inverse(0), Work::Inverse(1)]);

        // A transform costs several stereo products. The weights affect
        // distribution only. Every job runs exactly once, in dependency
        // order, before the first sample of the destination hop is read.
        let weight = |task: &Work| match task {
            Work::Product { .. } => 1,
            _ => 4,
        };
        // The 512-frame inverse is the last job in its tier.  If it remains
        // in the final (slot 7) bucket it lands on the same 4,096-frame phase
        // as the late tier's slot-63 work.  Reserve that bucket and finish
        // the middle tier one head earlier.  Products still precede the
        // inverse because the job order is unchanged, while slot 7 is an
        // intentionally empty deadline margin.
        let total_slots = (B / head).max(1);
        let stagger_middle_inverse = total_slots == 8;
        let schedule_slots = if stagger_middle_inverse {
            total_slots - 1
        } else {
            total_slots
        };
        let total: usize = jobs
            .iter()
            .filter(|job| !stagger_middle_inverse || !matches!(job, Work::Inverse(_)))
            .map(weight)
            .sum();
        let mut offsets = vec![0; total_slots + 1];
        let mut units = 0;
        for job in &jobs {
            let slot = if stagger_middle_inverse && matches!(job, Work::Inverse(_)) {
                schedule_slots.saturating_sub(1)
            } else {
                (units * schedule_slots).checked_div(total).unwrap_or(0)
            };
            offsets[slot + 1] += 1;
            if !stagger_middle_inverse || !matches!(job, Work::Inverse(_)) {
                units += weight(job);
            }
        }
        for slot in 1..offsets.len() {
            offsets[slot] += offsets[slot - 1];
        }
        Ok(Some(Self {
            inputs,
            parts,
            write: 0,
            live: [0; 3],
            masks: vec![0; parts],
            pos: 0,
            newest: 0,
            valid: 0,
            jobs,
            offsets,
            dispatch: Dispatch::default(),
            forward,
            inverse,
            scratch,
            time,
            bins,
            sums: [vec![0.; Self::WIDTH], vec![0.; Self::WIDTH]],
            playing: vec![[0.; 2]; B],
            next: vec![[0.; 2]; B],
            ready: false,
        }))
    }

    fn reset(&mut self) {
        self.pos = 0;
        self.write = 0;
        self.live = [0; 3];
        self.newest = 0;
        self.valid = 0;
        self.ready = false;
        // Both output lanes, each valid history slot and each full
        // capture window are overwritten before reuse.
    }

    fn close_capture(&mut self) {
        self.write = (self.write + 1) % 3;
        self.live[self.write] = 0;
        self.newest = if self.newest == 0 {
            self.parts - 1
        } else {
            self.newest - 1
        };
        // Keep the extra bit of information about a valid previous hop
        // even for a tier with just one filter partition.
        self.valid = (self.valid + 1).min(self.parts + 1);
        self.masks[self.newest] = self.live[(self.write + 1) % 3] | self.live[(self.write + 2) % 3];
        for sum in &mut self.sums {
            sum.fill(0.);
        }
    }

    fn add(
        &mut self,
        inputs: &[[f32; MAX_HEAD]],
        live: u64,
        out: &mut [[f32; 2]],
        head_len: usize,
    ) -> bool {
        let end = self.pos + out.len();
        self.live[self.write] |= live;
        let offset = self.write * B + self.pos;
        for (row, src) in self.inputs.iter_mut().zip(inputs) {
            if !row.ring.is_empty() {
                row.ring[offset..offset + out.len()].copy_from_slice(&src[..out.len()]);
            }
        }
        if self.ready {
            for (dst, src) in out.iter_mut().zip(&self.playing[self.pos..end]) {
                dst[0] += src[0];
                dst[1] += src[1];
            }
        }
        self.pos = end;
        if !end.is_multiple_of(head_len) {
            return true;
        }
        if B == head_len {
            self.close_capture();
        }
        if self.valid != 0 {
            let slot = end / head_len - 1;
            if !self.execute(slot) {
                return false;
            }
            if end == B {
                std::mem::swap(&mut self.playing, &mut self.next);
                self.ready = true;
            }
        }
        if end == B {
            if B != head_len {
                self.close_capture();
            }
            self.pos = 0;
        }
        true
    }

    fn execute(&mut self, slot: usize) -> bool {
        let mut j = self.offsets[slot];
        let end = self.offsets[slot + 1];
        while j < end {
            match self.jobs[j] {
                Work::Forward(channel) => {
                    if self.masks[self.newest] & (1_u64 << channel) != 0 && !self.forward(channel) {
                        return false;
                    }
                    j += 1;
                }
                Work::Product { .. } => {
                    // Products are independent SIMD work.  Keep one
                    // dispatch boundary around the complete run instead of
                    // paying the scheduler overhead once per channel/lag.
                    let products = j;
                    while j < end && matches!(self.jobs[j], Work::Product { .. }) {
                        j += 1;
                    }
                    let jobs = &self.jobs[products..j];
                    let valid = self.valid;
                    let newest = self.newest;
                    let parts = self.parts;
                    let inputs = &self.inputs;
                    let masks = &self.masks;
                    let sums = &mut self.sums;
                    self.dispatch.run(|| {
                        for job in jobs {
                            let Work::Product { channel, lag } = *job else {
                                continue;
                            };
                            if lag >= valid {
                                continue;
                            }
                            let row = &inputs[channel];
                            let mut index = newest + lag;
                            if index >= parts {
                                index -= parts;
                            }
                            if masks[index] & (1_u64 << channel) == 0 {
                                continue;
                            }
                            let x = &row.history[index * Self::WIDTH..(index + 1) * Self::WIDTH];
                            for (sum, h) in sums.iter_mut().zip(&row.filters) {
                                mac(sum, x, &h[lag * Self::WIDTH..(lag + 1) * Self::WIDTH]);
                            }
                        }
                    });
                }
                Work::Inverse(ear) => {
                    if !self.inverse(ear) {
                        return false;
                    }
                    j += 1;
                }
            }
        }
        true
    }

    #[inline(never)]
    fn forward(&mut self, channel: usize) -> bool {
        let row = &mut self.inputs[channel];
        let previous = ((self.write + 1) % 3) * B;
        let newest = ((self.write + 2) % 3) * B;
        if self.valid == 1 {
            self.time[..B].fill(0.);
        } else {
            self.time[..B].copy_from_slice(&row.ring[previous..previous + B]);
        }
        self.time[B..].copy_from_slice(&row.ring[newest..newest + B]);
        if self
            .forward
            .process_with_scratch(
                &mut self.time[..B * 2],
                &mut self.bins[..B + 1],
                &mut self.scratch,
            )
            .is_err()
        {
            return false;
        }
        let pos = self.newest * Self::WIDTH;
        split(&self.bins, &mut row.history[pos..pos + Self::WIDTH]);
        true
    }

    #[inline(never)]
    fn inverse(&mut self, ear: usize) -> bool {
        let (re, im) = self.sums[ear].split_at(B + 1);
        for ((bin, &r), &i) in self.bins.iter_mut().zip(re).zip(im) {
            *bin = Complex32::new(r, i);
        }
        if self
            .inverse
            .process_with_scratch(
                &mut self.bins[..B + 1],
                &mut self.time[..B * 2],
                &mut self.scratch,
            )
            .is_err()
        {
            return false;
        }
        // Discard the circular overlap; only the final hop is linear.
        for (dst, src) in self.next.iter_mut().zip(&self.time[B..]) {
            dst[ear] = *src;
        }
        true
    }
}

#[cfg(test)]
mod schedule_tests {
    use super::*;

    #[test]
    fn callback_aligned_schedule_is_selected_once() {
        assert_eq!(Schedule::for_block(120), Schedule::FiveSmooth60);
        assert_eq!(Schedule::for_block(480), Schedule::FiveSmooth60);
        assert_eq!(Schedule::for_block(3840), Schedule::FiveSmooth60);
        assert_eq!(Schedule::for_block(128), Schedule::PowerOfTwo64);
        assert_eq!(Schedule::FiveSmooth60.partitions(), (60, 480, 3840));
        assert_eq!(Schedule::PowerOfTwo64.partitions(), (64, 512, 4096));
    }

    #[test]
    fn selected_schedule_prepares_real_const_generic_tiers() {
        let ir = vec![[vec![0.125; 9_000], vec![0.0625; 9_000]]; 2];
        let smooth = Nupols::new_for_block(&ir, 120).unwrap();
        assert_eq!(smooth.schedule(), Schedule::FiveSmooth60);
        assert_eq!(smooth.tier_lengths(), (60, 480, 3840));
        let power = Nupols::new_for_block(&ir, 64).unwrap();
        assert_eq!(power.schedule(), Schedule::PowerOfTwo64);
        assert_eq!(power.tier_lengths(), (64, 512, 4096));
    }

    #[test]
    fn middle_inverse_is_not_in_last_slot_of_late_cycle() {
        let ir = vec![[vec![0.125; 8193], vec![0.0625; 8193]]; 16];
        let tier = Tier::<MID>::new(&ir, 2 * MID, 2 * TAIL, MAX_HEAD)
            .unwrap()
            .unwrap();
        let last_slot = MID / MAX_HEAD - 1;
        let jobs = &tier.jobs[tier.offsets[last_slot]..tier.offsets[last_slot + 1]];
        assert!(
            jobs.is_empty(),
            "middle tier must finish before late slot 63"
        );
        let prior = &tier.jobs[tier.offsets[last_slot - 1]..tier.offsets[last_slot]];
        assert_eq!(
            prior
                .iter()
                .filter(|job| matches!(job, Work::Inverse(_)))
                .count(),
            2,
            "both middle inverses must complete in slot 6"
        );
    }

    #[test]
    fn five_smooth_middle_inverse_is_staggered_out_of_slot_seven() {
        let ir = vec![[vec![0.125; 7_680], vec![0.0625; 7_680]]; 2];
        let tier = Tier::<480>::new(&ir, 960, 7_680, 60).unwrap().unwrap();
        let slot_seven = &tier.jobs[tier.offsets[7]..tier.offsets[8]];
        assert!(
            slot_seven.is_empty(),
            "five-smooth slot 7 must be a deadline margin"
        );
        let slot_six = &tier.jobs[tier.offsets[6]..tier.offsets[7]];
        assert_eq!(
            slot_six
                .iter()
                .filter(|job| matches!(job, Work::Inverse(_)))
                .count(),
            2,
            "both 480-frame inverses must complete in slot 6"
        );
    }

    fn render_impulse(block_frames: usize, ir: &[[Vec<f32>; 2]]) -> Vec<[f32; 2]> {
        let mut convolver = Nupols::new_for_block(ir, block_frames).unwrap();
        let input = vec![1.0_f32]
            .into_iter()
            .chain(std::iter::repeat(0.0))
            .take(10_000)
            .collect::<Vec<_>>();
        let mut output = Vec::with_capacity(input.len());
        let mut offset = 0;
        while offset < input.len() {
            let end = (offset + block_frames).min(input.len());
            let mut block = vec![[0.0; 2]; end - offset];
            assert!(convolver.process(&[&input[offset..end]], &mut block));
            output.extend(block);
            offset = end;
        }
        output
    }

    #[test]
    fn both_schedules_match_direct_convolution_at_partition_boundaries() {
        let boundary_lags = [0usize, 59, 60, 959, 960, 7679, 7680];
        let mut left = vec![0.0_f32; 8_000];
        for (index, lag) in boundary_lags.into_iter().enumerate() {
            left[lag] = 0.01 * (index as f32 + 1.0);
        }
        let ir = [[left, vec![0.0; 8_000]]];
        let smooth = render_impulse(60, &ir);
        let power = render_impulse(64, &ir);
        for (index, lag) in boundary_lags.into_iter().enumerate() {
            let expected = 0.01 * (index as f32 + 1.0);
            assert!((smooth[lag][0] - expected).abs() < 2e-4);
            assert!((power[lag][0] - expected).abs() < 2e-4);
            assert!((smooth[lag][0] - power[lag][0]).abs() < 2e-4);
        }
    }

    #[test]
    fn process_planar_fused_matches_process_planar_and_resets_on_limit_violation() {
        let mut h = vec![0.0_f32; 512];
        h[0] = 0.5;
        h[150] = 0.25;
        let ir = [[h.clone(), h]];
        let mut reference = Nupols::new_for_block(&ir, 120).unwrap();
        let mut fused = Nupols::new_for_block(&ir, 120).unwrap();

        let valid = vec![
            (0..120)
                .map(|i| ((i as f32) * 0.1).sin() * 0.25)
                .collect::<Vec<_>>(),
        ];
        let mut ref_out = vec![[0.0_f32; 2]; 120];
        let mut fused_out = vec![[0.0_f32; 2]; 120];
        assert!(reference.process_planar(&valid, &mut ref_out));
        assert!(fused.process_planar_fused(&valid, &mut fused_out));
        assert_eq!(fused_out, ref_out);

        // Violation in the second 60-sample sub-block must reset filter state
        // and zero the entire output buffer (including the first sub-block).
        for bad in [f32::MAX, f32::INFINITY, f32::NAN] {
            let mut primed = Nupols::new_for_block(&ir, 120).unwrap();
            let mut out = vec![[0.0_f32; 2]; 120];
            assert!(primed.process_planar_fused(&valid, &mut out));
            assert!(out[0][0] != 0.0 || out[1][0] != 0.0);

            let mut faulty = valid.clone();
            faulty[0][75] = bad;
            out.fill([9.0; 2]);
            assert!(!primed.process_planar_fused(&faulty, &mut out));
            assert!(
                out.iter().all(|&sample| sample == [0.0; 2]),
                "fused violation ({bad}) must zero the entire output slice"
            );

            // Pending tail from the first valid block must be cleared by reset().
            let silence = vec![vec![0.0_f32; 120]];
            assert!(primed.process_planar_fused(&silence, &mut out));
            assert!(
                out.iter().all(|&sample| sample == [0.0; 2]),
                "fused violation ({bad}) must reset filter history"
            );
        }

        // Wrong channel count or short plane also resets and zeroes output.
        let mut out = vec![[7.0_f32; 2]; 120];
        assert!(!fused.process_planar_fused(&[], &mut out));
        assert!(out.iter().all(|&sample| sample == [0.0; 2]));
        out.fill([7.0; 2]);
        assert!(!fused.process_planar_fused(&[vec![0.0; 60]], &mut out));
        assert!(out.iter().all(|&sample| sample == [0.0; 2]));
    }

    #[test]
    fn zero_head_and_short_tier_are_skipped_while_matching_full_convolution_bit_for_bit() {
        let len = 10_000;
        let mut late_left = vec![0.0_f32; len];
        let mut late_right = vec![0.0_f32; len];
        for lag in [2400usize, 2401, 3000, 7679, 7680, 8191, 8192, 9999] {
            late_left[lag] = 0.05 * ((lag % 7) as f32 + 1.0);
            late_right[lag] = -0.03 * ((lag % 5) as f32 + 1.0);
        }
        let late_ir = [[late_left.clone(), late_right.clone()]];

        for (block_frames, expected_tiers) in
            [(120usize, (0, 480, 3840)), (64usize, (0, 512, 4096))]
        {
            let mut skipped = Nupols::new_for_block(&late_ir, block_frames).unwrap();
            assert!(!skipped.has_head);
            assert_eq!(skipped.tier_lengths(), expected_tiers);
            assert_eq!(skipped.tail_frames(), len - 1);

            // Compare bit-for-bit against a convolver forced to execute the direct head
            // loop and short tier by adding a second channel with taps only in 0..960
            // fed with silence on that channel.
            let mut dummy_head = vec![0.0_f32; len];
            dummy_head[0] = 0.1;
            dummy_head[64] = 0.1;
            let forced_ir = [
                [late_left.clone(), late_right.clone()],
                [dummy_head, vec![0.0; len]],
            ];
            let mut forced = Nupols::new_for_block(&forced_ir, block_frames).unwrap();
            assert!(forced.has_head);
            assert_ne!(forced.tier_lengths().0, 0);

            let total_frames = 12_000;
            let signal: Vec<f32> = (0..total_frames)
                .map(|i| {
                    if i < 600 {
                        ((i as f32) * 0.13).sin() * 0.25
                    } else {
                        0.0
                    }
                })
                .collect();
            let silence = vec![0.0_f32; total_frames];

            let mut offset = 0;
            while offset < total_frames {
                let end = (offset + block_frames).min(total_frames);
                let n = end - offset;
                let mut out_skipped = vec![[f32::NAN; 2]; n];
                let mut out_forced = vec![[f32::NAN; 2]; n];
                assert!(skipped.process(&[&signal[offset..end]], &mut out_skipped));
                assert!(forced.process(
                    &[&signal[offset..end], &silence[offset..end]],
                    &mut out_forced
                ));
                assert_eq!(
                    out_skipped, out_forced,
                    "bit-for-bit mismatch at block_frames={block_frames} offset={offset}"
                );
                offset = end;
            }

            // input_limit overflow check and reset() still hold when head/short are skipped.
            let mut out = vec![[9.0_f32; 2]; block_frames];
            let mut bad = vec![0.0_f32; block_frames];
            bad[block_frames / 2] = f32::MAX;
            assert!(!skipped.process_planar_fused(&[bad], &mut out));
            assert!(out.iter().all(|&sample| sample == [0.0; 2]));
        }
    }

    #[test]
    fn tier_omits_forward_for_inactive_channels_and_returns_none_when_empty() {
        let empty = vec![[vec![0.0_f32; 1024], vec![0.0_f32; 1024]]; 4];
        assert!(Tier::<60>::new(&empty, 60, 960, 60).unwrap().is_none());
        assert!(Tier::<64>::new(&empty, 64, 1024, 64).unwrap().is_none());

        let mut active_ir = vec![[vec![0.0_f32; 7_680], vec![0.0_f32; 7_680]]; 4];
        active_ir[1][0][2_400] = 0.25;
        active_ir[3][1][3_000] = -0.125;
        let tier = Tier::<480>::new(&active_ir, 960, 7_680, 60)
            .unwrap()
            .unwrap();
        let forwards: Vec<usize> = tier
            .jobs
            .iter()
            .filter_map(|job| match *job {
                Work::Forward(ch) => Some(ch),
                _ => None,
            })
            .collect();
        assert_eq!(forwards, vec![1, 3]);
        assert!(tier.inputs[0].ring.is_empty());
        assert!(tier.inputs[2].ring.is_empty());
        assert!(!tier.inputs[1].ring.is_empty());
        assert!(!tier.inputs[3].ring.is_empty());
    }
}
