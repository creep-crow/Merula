//! Fixed-size Mode 2 frequency-response layering.
//!
//! The wet-return directivity bank is kept separate from the post-room bank.
//! This is what keeps the anechoic direct path free of the loudspeaker DI
//! correction while still allowing the parametric room return to follow the
//! requested physical model.
use crate::{HybridSpatialConfig, PCM_FLOOR, SAMPLE_RATE_HZ, calibration, mixer};
use std::f64::consts::{FRAC_1_SQRT_2, PI};

const FACTORS: [f64; 6] = [1.0, 1.0, 0.85, 1.45, 1.15, 0.85];
const PINK_GRID: usize = 128;
const IIR_TAIL_FRAMES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrrCompPreview {
    pub listening_distance_m: f32,
    pub schroeder_hz: f32,
    pub sub_schroeder_bass_db: f32,
    pub wet_di_63hz_db: f32,
    pub wet_di_8khz_db: f32,
    pub tilt_db_per_oct: f32,
    pub direct_63hz_db: f32,
    pub direct_500hz_db: f32,
    pub direct_8khz_db: f32,
    pub trim_db: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Coeff {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coeff {
    const IDENTITY: Self = Self {
        b0: 1.,
        b1: 0.,
        b2: 0.,
        a1: 0.,
        a2: 0.,
    };
}

/// The fixed-size transfer-function part of a DRR update.  The control side
/// computes this once and the render side only copies these coefficients into
/// its already allocated transition banks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrrCompPlan {
    wet: BankDesign,
    post: BankDesign,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BankDesign {
    coeff: [Coeff; 3],
    gain: f32,
}

/// Number of atomic 64-bit words used by the lock-free plan handoff.
pub const DRR_COMP_PLAN_WORDS: usize = 16;

#[derive(Clone, Copy)]
struct Bank {
    coeff: [Coeff; 3],
    state: [[f32; 2]; 3],
    gain: f32,
}

impl Bank {
    const IDENTITY: Self = Self {
        coeff: [Coeff::IDENTITY; 3],
        state: [[0.; 2]; 3],
        gain: 1.,
    };

    fn with_coeff(coeff: [Coeff; 3], gain: f32, seed: Option<&Self>) -> Self {
        Self {
            coeff,
            state: seed.map_or([[0.; 2]; 3], |bank| bank.state),
            gain,
        }
    }

    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let mut y = x;
        for (coeff, state) in self.coeff.iter().zip(&mut self.state) {
            let input = y;
            let z1 = state[0];
            let z2 = state[1];
            y = coeff.b0 * input + z1;
            state[0] = clean(coeff.b1 * input - coeff.a1 * y + z2);
            state[1] = clean(coeff.b2 * input - coeff.a2 * y);
        }
        clean(y * self.gain)
    }

    fn clear_state(&mut self) {
        self.state = [[0.; 2]; 3];
    }
}

impl DrrCompPlan {
    fn from_design(wet: StereoBank, post: StereoBank) -> Self {
        Self {
            wet: BankDesign {
                coeff: wet.left.coeff,
                gain: wet.left.gain,
            },
            post: BankDesign {
                coeff: post.left.coeff,
                gain: post.left.gain,
            },
        }
    }

    pub fn words(self) -> [u64; DRR_COMP_PLAN_WORDS] {
        let mut bits = [0_u32; DRR_COMP_PLAN_WORDS * 2];
        let mut index = 0;
        for design in [self.wet, self.post] {
            for coeff in design.coeff {
                for value in [coeff.b0, coeff.b1, coeff.b2, coeff.a1, coeff.a2] {
                    bits[index] = value.to_bits();
                    index += 1;
                }
            }
            bits[index] = design.gain.to_bits();
            index += 1;
        }
        std::array::from_fn(|i| u64::from(bits[2 * i]) | (u64::from(bits[2 * i + 1]) << 32))
    }

    pub fn from_words(words: [u64; DRR_COMP_PLAN_WORDS]) -> Self {
        let bits: [u32; DRR_COMP_PLAN_WORDS * 2] = std::array::from_fn(|i| {
            if i & 1 == 0 {
                words[i / 2] as u32
            } else {
                (words[i / 2] >> 32) as u32
            }
        });
        let mut index = 0;
        let mut next_design = || {
            let coeff = std::array::from_fn(|_| {
                let values: [f32; 5] = std::array::from_fn(|_| {
                    let value = f32::from_bits(bits[index]);
                    index += 1;
                    value
                });
                Coeff {
                    b0: values[0],
                    b1: values[1],
                    b2: values[2],
                    a1: values[3],
                    a2: values[4],
                }
            });
            let gain = f32::from_bits(bits[index]);
            index += 1;
            BankDesign { coeff, gain }
        };
        Self {
            wet: next_design(),
            post: next_design(),
        }
    }

    fn wet_bank(self, seed: Option<&StereoBank>) -> StereoBank {
        StereoBank::with_design(self.wet, seed)
    }

    fn post_bank(self, seed: Option<&StereoBank>) -> StereoBank {
        StereoBank::with_design(self.post, seed)
    }
}

#[derive(Clone, Copy)]
struct StereoBank {
    left: Bank,
    right: Bank,
}

impl StereoBank {
    const IDENTITY: Self = Self {
        left: Bank::IDENTITY,
        right: Bank::IDENTITY,
    };

    fn with_coeff(coeff: [Coeff; 3], gain: f32, seed: Option<&Self>) -> Self {
        Self {
            left: Bank::with_coeff(coeff, gain, seed.map(|bank| &bank.left)),
            right: Bank::with_coeff(coeff, gain, seed.map(|bank| &bank.right)),
        }
    }

    fn with_design(design: BankDesign, seed: Option<&Self>) -> Self {
        Self::with_coeff(design.coeff, design.gain, seed)
    }

    #[inline(always)]
    fn process(&mut self, pair: [f32; 2]) -> [f32; 2] {
        [self.left.process(pair[0]), self.right.process(pair[1])]
    }

    fn clear_state(&mut self) {
        self.left.clear_state();
        self.right.clear_state();
    }

    fn is_identity(&self) -> bool {
        self.left.coeff == [Coeff::IDENTITY; 3]
            && self.right.coeff == [Coeff::IDENTITY; 3]
            && self.left.gain == 1.
            && self.right.gain == 1.
    }

    fn coeff_equal(&self, other: &Self) -> bool {
        self.left.coeff == other.left.coeff && self.right.coeff == other.right.coeff
    }

    fn gain_equal(&self, other: &Self) -> bool {
        self.left.gain == other.left.gain && self.right.gain == other.right.gain
    }
}

/// A fixed-size stereo bank with a sample-domain retarget fade.
///
/// `reset_state` clears only delay registers. Coefficients and the active flag
/// remain intact so an engine reset cannot silently disable a configured bank.
struct FilterTransition {
    current: StereoBank,
    target: StereoBank,
    queued: Option<StereoBank>,
    fade: usize,
    active: bool,
    cold: bool,
}

impl FilterTransition {
    fn new(bank: StereoBank, active: bool) -> Self {
        Self {
            current: bank,
            target: bank,
            queued: None,
            fade: mixer::FADE,
            active,
            cold: true,
        }
    }

    fn reset_state(&mut self) {
        if let Some(queued) = self.queued.take() {
            self.target = queued;
        }
        self.current.clear_state();
        self.target.clear_state();
        self.current = self.target;
        self.fade = mixer::FADE;
    }

    fn configure(&mut self, next: StereoBank, active: bool) {
        if !active {
            self.current = next;
            self.target = next;
            self.queued = None;
            self.fade = mixer::FADE;
            self.active = false;
            self.cold = true;
            return;
        }
        if self.cold || !self.active {
            self.current = next;
            self.target = next;
            self.queued = None;
            self.fade = mixer::FADE;
            self.active = true;
            self.cold = false;
            return;
        }
        if self.fade < mixer::FADE {
            if self.target.coeff_equal(&next) && self.target.gain_equal(&next) {
                self.queued = None;
            } else {
                self.queued = Some(next);
            }
            self.active = true;
            return;
        }
        if self.target.coeff_equal(&next) && self.target.gain_equal(&next) {
            self.queued = None;
            self.active = true;
            return;
        }
        self.target = StereoBank::with_coeff(next.left.coeff, next.left.gain, Some(&self.current));
        self.queued = None;
        self.fade = 0;
        self.active = true;
    }

    fn is_bypassed(&self) -> bool {
        !self.active
            || (self.fade == mixer::FADE
                && self.queued.is_none()
                && self.current.is_identity()
                && self.target.is_identity())
    }

    #[inline(always)]
    fn process(&mut self, samples: &mut [[f32; 2]]) {
        if self.is_bypassed() {
            return;
        }
        for pair in samples {
            if self.fade == mixer::FADE {
                *pair = self.current.process(*pair);
                continue;
            }
            let old = self.current.process(*pair);
            let new = self.target.process(*pair);
            let t = self.fade as f32 / mixer::FADE as f32;
            let t = t * t * (3. - 2. * t);
            *pair = [
                clean(old[0] + (new[0] - old[0]) * t),
                clean(old[1] + (new[1] - old[1]) * t),
            ];
            self.fade += 1;
            if self.fade == mixer::FADE {
                self.current = self.target;
                if let Some(queued) = self.queued.take()
                    && (!self.current.coeff_equal(&queued) || !self.current.gain_equal(&queued))
                {
                    self.target = StereoBank::with_coeff(
                        queued.left.coeff,
                        queued.left.gain,
                        Some(&self.current),
                    );
                    self.fade = 0;
                }
            }
        }
        self.cold = false;
    }

    fn tail_frames(&self) -> usize {
        if self.active
            && (!self.current.is_identity()
                || !self.target.is_identity()
                || self.queued.as_ref().is_some_and(|bank| !bank.is_identity()))
        {
            IIR_TAIL_FRAMES
        } else {
            0
        }
    }
}

/// Wet-only loudspeaker directivity shading for the Path C room return.
pub(crate) struct WetDirectivityFilter {
    transition: FilterTransition,
}

impl WetDirectivityFilter {
    #[allow(dead_code)]
    pub(crate) fn new(h: &HybridSpatialConfig, active: bool) -> Self {
        Self::new_precomputed(prepare_drr_comp(h), active)
    }

    pub(crate) fn new_precomputed(plan: DrrCompPlan, active: bool) -> Self {
        Self {
            transition: FilterTransition::new(plan.wet_bank(None), active),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn configure(&mut self, h: &HybridSpatialConfig, active: bool) {
        self.configure_precomputed(prepare_drr_comp(h), active)
    }

    pub(crate) fn configure_precomputed(&mut self, plan: DrrCompPlan, active: bool) {
        self.transition.configure(plan.wet_bank(None), active);
    }

    pub(crate) fn reset_state(&mut self) {
        self.transition.reset_state();
    }

    pub(crate) fn is_bypassed(&self) -> bool {
        self.transition.is_bypassed()
    }

    #[inline(always)]
    pub(crate) fn process(&mut self, samples: &mut [[f32; 2]]) {
        self.transition.process(samples);
    }

    pub(crate) fn tail_frames(&self) -> usize {
        self.transition.tail_frames()
    }
}

/// Mode 2 post-room bank containing the sub-Schroeder shelf and optional tilt.
pub(crate) struct DrrCompensator {
    transition: FilterTransition,
}

impl DrrCompensator {
    #[allow(dead_code)]
    pub(crate) fn new(h: &HybridSpatialConfig, active: bool) -> Self {
        Self::new_precomputed(prepare_drr_comp(h), active)
    }

    pub(crate) fn new_precomputed(plan: DrrCompPlan, active: bool) -> Self {
        Self {
            transition: FilterTransition::new(plan.post_bank(None), active),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn configure(&mut self, h: &HybridSpatialConfig, active: bool) {
        self.configure_precomputed(prepare_drr_comp(h), active)
    }

    pub(crate) fn configure_precomputed(&mut self, plan: DrrCompPlan, active: bool) {
        self.transition.configure(plan.post_bank(None), active);
    }

    pub(crate) fn reset_state(&mut self) {
        self.transition.reset_state();
    }

    #[inline(always)]
    pub(crate) fn process(&mut self, spatial: &mut [[f32; 2]]) {
        self.transition.process(spatial);
    }

    pub(crate) fn tail_frames(&self) -> usize {
        self.transition.tail_frames()
    }

    #[cfg(test)]
    fn is_bypassed(&self) -> bool {
        self.transition.is_bypassed()
    }
}

#[derive(Clone, Copy)]
struct Design {
    bank: StereoBank,
    trim_db: f64,
    sub_bass_db: f64,
}

#[inline(always)]
fn clean(x: f32) -> f32 {
    if x.abs().to_bits() < PCM_FLOOR.to_bits() {
        0.
    } else {
        x
    }
}

fn listening_distance(h: &HybridSpatialConfig) -> f64 {
    let [w, d, _] = h.room_dims_m.map(f64::from);
    (0.40 * (w * d).sqrt()).clamp(1.2, 3.5)
}

fn schroeder_hz(h: &HybridSpatialConfig) -> f64 {
    let [w, d, hgt] = h.room_dims_m.map(f64::from);
    let volume = w * d * hgt;
    (2000.0 * (f64::from(h.rt60_mid_s) / volume).sqrt()).clamp(105.0, 200.0)
}

fn room_power(h: &HybridSpatialConfig, f: f64) -> (f64, f64) {
    let [w, d, hgt] = h.room_dims_m.map(f64::from);
    let volume = w * d * hgt;
    let surface = 2. * (w * d + d * hgt + w * hgt);
    let distance = listening_distance(h);
    let q_monitor = 1. + 2.55 * (f / 1000.).powf(0.78);
    let oct = (f / 1000.).log2();
    let rt_ratio = if oct < 0. {
        1. + 0.38 * (1. - (0.45 * oct).exp())
    } else {
        (1. - 0.105 * oct).max(0.45)
    };
    let rt = f64::from(h.rt60_mid_s) * rt_ratio;
    let alpha = (1. - (-0.161 * volume / (surface * rt)).exp()).min(0.95);
    let resistance = surface * alpha / (1. - alpha);
    let physical = 1. + (16. * PI * distance * distance) / (q_monitor * resistance);

    let size = [w, hgt, d];
    let mean = 0.161 * volume / (surface * f64::from(h.rt60_mid_s));
    let omega = 2. * PI * f / f64::from(SAMPLE_RATE_HZ);
    let mut early = 0.;
    for (i, factor) in FACTORS.into_iter().enumerate() {
        let idx = (mean * factor * 32.).round().clamp(0., 256.);
        let pres = (-0.5 * idx / 32.).exp();
        let pole = 0.12 + 0.19 * (1. - pres);
        let width = size[i / 2];
        let h2 = (1. - pole).powi(2) / (1. + pole * pole - 2. * pole * (omega).cos());
        early += 2. * (pres * 0.265 / width).powi(2) * h2;
    }
    let late = 0.049 / (1. + (f / 8000.).powi(2));
    let protection = 10_f64.powf(-0.5625 * f64::from(h.drr_front_protect_db) / 10.);
    let merula = 1.
        + (early + late)
            * wet_di_power_gain(h, f)
            * f64::from(h.externalization).powi(2)
            * protection;
    (physical, merula)
}

fn sub_schroeder_bass_db(h: &HybridSpatialConfig) -> f64 {
    let (physical_63, merula_63) = room_power(h, 63.);
    let (physical_1k, merula_1k) = room_power(h, 1000.);
    let raw = 10. * (physical_63 / physical_1k).log10() - 10. * (merula_63 / merula_1k).log10();
    let full = 5.5 * (raw.max(0.) / 5.5).tanh();
    f64::from(h.drr_fr_comp) * full
}

fn shelf_coeff(gain_db: f64, frequency: f64, high: bool, q: f64) -> Coeff {
    if gain_db == 0. {
        return Coeff::IDENTITY;
    }
    let a = 10_f64.powf(gain_db / 40.);
    let w0 = 2. * PI * frequency / f64::from(SAMPLE_RATE_HZ);
    let cos = w0.cos();
    let sin = w0.sin();
    let alpha = sin / (2. * q);
    let two_sqrt_a_alpha = 2. * a.sqrt() * alpha;
    let (b0, b1, b2, a0, a1, a2) = if high {
        (
            a * ((a + 1.) + (a - 1.) * cos + two_sqrt_a_alpha),
            -2. * a * ((a - 1.) + (a + 1.) * cos),
            a * ((a + 1.) + (a - 1.) * cos - two_sqrt_a_alpha),
            (a + 1.) - (a - 1.) * cos + two_sqrt_a_alpha,
            2. * ((a - 1.) - (a + 1.) * cos),
            (a + 1.) - (a - 1.) * cos - two_sqrt_a_alpha,
        )
    } else {
        (
            a * ((a + 1.) - (a - 1.) * cos + two_sqrt_a_alpha),
            2. * a * ((a - 1.) - (a + 1.) * cos),
            a * ((a + 1.) - (a - 1.) * cos - two_sqrt_a_alpha),
            (a + 1.) + (a - 1.) * cos + two_sqrt_a_alpha,
            -2. * ((a - 1.) + (a + 1.) * cos),
            (a + 1.) + (a - 1.) * cos - two_sqrt_a_alpha,
        )
    };
    let inv = 1. / a0;
    Coeff {
        b0: (b0 * inv) as f32,
        b1: (b1 * inv) as f32,
        b2: (b2 * inv) as f32,
        a1: (a1 * inv) as f32,
        a2: (a2 * inv) as f32,
    }
}

fn response_db(coeff: Coeff, frequency: f64) -> f64 {
    let w = 2. * PI * frequency / f64::from(SAMPLE_RATE_HZ);
    let c = w.cos();
    let s = w.sin();
    let c2 = (2. * w).cos();
    let s2 = (2. * w).sin();
    let magnitude = |b0: f32, b1: f32, b2: f32| {
        let real = f64::from(b0) + f64::from(b1) * c + f64::from(b2) * c2;
        let imag = -f64::from(b1) * s - f64::from(b2) * s2;
        real * real + imag * imag
    };
    let numerator = magnitude(coeff.b0, coeff.b1, coeff.b2);
    let denominator = magnitude(1., coeff.a1, coeff.a2);
    10. * (numerator / denominator).log10()
}

fn bank_response_db(coeff: &[Coeff], frequency: f64) -> f64 {
    coeff
        .iter()
        .copied()
        .map(|c| response_db(c, frequency))
        .sum()
}

fn trim_lin(coeff: &[Coeff]) -> f64 {
    let mut reference = 0.;
    let mut output = 0.;
    for i in 0..PINK_GRID {
        let t = i as f64 / (PINK_GRID - 1) as f64;
        let frequency = 20. * 1000_f64.powf(t);
        let weight = calibration::pink_weight_hz(frequency) * frequency;
        reference += weight;
        output += weight * 10_f64.powf(bank_response_db(coeff, frequency) / 10.);
    }
    (reference / output).sqrt()
}

#[derive(Clone, Copy)]
struct WetDiDesign {
    coeff: [Coeff; 3],
    trim_lin: f64,
}

fn wet_di_design(h: &HybridSpatialConfig) -> StereoBank {
    let gamma = f64::from(h.drr_fr_comp);
    if gamma == 0. {
        return StereoBank::IDENTITY;
    }
    let low = shelf_coeff(3.8 * gamma, 320., false, 0.45);
    let high = shelf_coeff(-5.2 * gamma, 2800., true, 0.45);
    let trim = trim_lin(&[low, high]);
    StereoBank::with_coeff([low, high, Coeff::IDENTITY], trim as f32, None)
}

fn wet_di_design_for_response(h: &HybridSpatialConfig) -> WetDiDesign {
    let bank = wet_di_design(h);
    WetDiDesign {
        coeff: bank.left.coeff,
        trim_lin: f64::from(bank.left.gain),
    }
}

fn wet_di_power_gain(h: &HybridSpatialConfig, frequency: f64) -> f64 {
    let design = wet_di_design_for_response(h);
    design.trim_lin.powi(2) * 10_f64.powf(bank_response_db(&design.coeff, frequency) / 10.)
}

fn post_room_design(h: &HybridSpatialConfig) -> Design {
    if h.drr_fr_comp == 0. && h.preference_tilt_db_per_oct == 0. {
        return Design {
            bank: StereoBank::IDENTITY,
            trim_db: 0.,
            sub_bass_db: 0.,
        };
    }
    let bass_db = sub_schroeder_bass_db(h);
    let sub = shelf_coeff(bass_db, schroeder_hz(h), false, FRAC_1_SQRT_2);
    let tilt = f64::from(h.preference_tilt_db_per_oct);
    let tilt_low = shelf_coeff(-4.175 * tilt, 240., false, 0.38);
    let tilt_high = shelf_coeff(4.125 * tilt, 3400., true, 0.38);
    let coeff = [sub, tilt_low, tilt_high];
    let trim = trim_lin(&coeff);
    Design {
        bank: StereoBank::with_coeff(coeff, trim as f32, None),
        trim_db: 20. * trim.log10(),
        sub_bass_db: bass_db,
    }
}

/// Build both fixed-size filter banks on the control path.  No caller on the
/// render path should need to evaluate the room model or pink-grid trim.
pub fn prepare_drr_comp(h: &HybridSpatialConfig) -> DrrCompPlan {
    DrrCompPlan::from_design(wet_di_design(h), post_room_design(h).bank)
}

fn bank_relative_db(bank: &StereoBank, frequency: f64, reference: f64) -> f64 {
    let response =
        bank_response_db(&bank.left.coeff, frequency) + 20. * f64::from(bank.left.gain).log10();
    let reference_response =
        bank_response_db(&bank.left.coeff, reference) + 20. * f64::from(bank.left.gain).log10();
    response - reference_response
}

pub fn preview_drr_fr_comp(h: &HybridSpatialConfig) -> DrrCompPreview {
    let wet = wet_di_design(h);
    let post = post_room_design(h);
    DrrCompPreview {
        listening_distance_m: listening_distance(h) as f32,
        schroeder_hz: schroeder_hz(h) as f32,
        sub_schroeder_bass_db: post.sub_bass_db as f32,
        wet_di_63hz_db: bank_relative_db(&wet, 63., 1000.) as f32,
        wet_di_8khz_db: bank_relative_db(&wet, 8000., 1000.) as f32,
        tilt_db_per_oct: h.preference_tilt_db_per_oct,
        direct_63hz_db: bank_relative_db(&post.bank, 63., 1000.) as f32,
        direct_500hz_db: bank_relative_db(&post.bank, 500., 1000.) as f32,
        direct_8khz_db: bank_relative_db(&post.bank, 8000., 1000.) as f32,
        trim_db: post.trim_db as f32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BinauralConfig;

    fn pink_level(bank: &StereoBank) -> f64 {
        let mut reference = 0.;
        let mut output = 0.;
        for i in 0..PINK_GRID {
            let t = i as f64 / (PINK_GRID - 1) as f64;
            let frequency = 20. * 1000_f64.powf(t);
            let weight = calibration::pink_weight_hz(frequency) * frequency;
            reference += weight;
            output += weight
                * 10_f64.powf(
                    (bank_response_db(&bank.left.coeff, frequency)
                        + 20. * f64::from(bank.left.gain).log10())
                        / 10.,
                );
        }
        10. * (output / reference).log10()
    }

    #[test]
    fn zero_compensation_is_an_exact_identity() {
        let h = &BinauralConfig::default().hybrid;
        let preview = preview_drr_fr_comp(h);
        assert_eq!(preview.sub_schroeder_bass_db, 0.);
        assert_eq!(preview.wet_di_63hz_db, 0.);
        assert_eq!(preview.wet_di_8khz_db, 0.);
        assert_eq!(preview.direct_63hz_db, 0.);
        assert_eq!(preview.direct_500hz_db, 0.);
        assert_eq!(preview.direct_8khz_db, 0.);
        assert_eq!(preview.trim_db, 0.);
        let mut drr = DrrCompensator::new(h, true);
        let mut samples = [[1., -2.], [f32::MIN_POSITIVE / 2., 0.5]];
        let original = samples;
        drr.process(&mut samples);
        assert_eq!(samples, original);
    }

    #[test]
    fn wet_directivity_is_room_only_and_has_locked_endpoints() {
        let mut config = BinauralConfig::reference();
        config.hybrid.drr_fr_comp = 1.;
        let preview = preview_drr_fr_comp(&config.hybrid);
        assert!(
            preview.wet_di_63hz_db >= 2.0,
            "{:?}",
            preview.wet_di_63hz_db
        );
        assert!(
            preview.wet_di_8khz_db <= -2.5,
            "{:?}",
            preview.wet_di_8khz_db
        );
        assert!(
            preview.direct_500hz_db.abs() <= 0.10,
            "{:?}",
            preview.direct_500hz_db
        );
        for frequency in [1000., 2000., 4000., 8000., 16000., 20000.] {
            let db = bank_relative_db(&post_room_design(&config.hybrid).bank, frequency, 1000.);
            assert!(db.abs() <= 0.02, "{frequency} Hz was {db} dB");
        }
    }

    #[test]
    fn preference_tilt_tracks_the_requested_slope() {
        let mut config = BinauralConfig::reference();
        config.hybrid.preference_tilt_db_per_oct = -0.8;
        let bank = post_room_design(&config.hybrid).bank;
        for frequency in [
            63.0_f64, 125., 250., 500., 1000., 2000., 4000., 8000., 16000.,
        ] {
            let expected = -0.8 * (frequency / 1000.).log2();
            let actual = bank_relative_db(&bank, frequency, 1000.);
            assert!(
                (actual - expected).abs() <= 0.25,
                "{frequency} Hz {actual} vs {expected}"
            );
        }
    }

    #[test]
    fn pink_loudness_is_normalized_across_both_controls() {
        let mut levels = Vec::new();
        for gamma in [0., 0.25, 0.5, 0.75, 1.] {
            for tilt in [-1.2, -0.8, 0., 0.6] {
                let mut config = BinauralConfig::reference();
                config.hybrid.drr_fr_comp = gamma;
                config.hybrid.preference_tilt_db_per_oct = tilt;
                levels.push(pink_level(&post_room_design(&config.hybrid).bank));
            }
        }
        let max = levels.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let min = levels.iter().copied().fold(f64::INFINITY, f64::min);
        assert!(
            max - min <= 0.15,
            "BS.1770 pink spread was {} LU",
            max - min
        );
    }

    #[test]
    fn reset_state_preserves_active_configuration() {
        let mut config = BinauralConfig::reference();
        config.hybrid.drr_fr_comp = 1.;
        let mut drr = DrrCompensator::new(&config.hybrid, true);
        assert!(!drr.is_bypassed());
        drr.reset_state();
        assert!(!drr.is_bypassed());
        let mut samples = [[1., 1.]];
        drr.process(&mut samples);
        assert!(samples[0][0].is_finite());
        assert_ne!(samples[0][0], 1.);
    }

    #[test]
    fn mid_fade_retarget_keeps_the_current_sample_continuous() {
        let mut first = BinauralConfig::reference();
        first.hybrid.drr_fr_comp = 1.;
        let mut second = first.clone();
        second.hybrid.preference_tilt_db_per_oct = -0.8;
        let mut third = first.clone();
        third.hybrid.drr_fr_comp = 0.35;
        third.hybrid.preference_tilt_db_per_oct = 0.6;
        let third_bank = post_room_design(&third.hybrid).bank;

        let mut transition = FilterTransition::new(post_room_design(&first.hybrid).bank, true);
        let mut warm = [[0.7_f32, -0.3_f32]; 8];
        transition.process(&mut warm);
        transition.configure(post_room_design(&second.hybrid).bank, true);
        let mut half = [[0.25_f32, -0.15_f32]; mixer::FADE / 2];
        transition.process(&mut half);
        assert_eq!(transition.fade, mixer::FADE / 2);

        let before = half[half.len() - 1];
        transition.configure(third_bank, true);
        let mut next_sample = [[0.25_f32, -0.15_f32]];
        transition.process(&mut next_sample);
        assert!(
            (next_sample[0][0] - before[0]).abs() < 0.02
                && (next_sample[0][1] - before[1]).abs() < 0.02,
            "mid-fade retarget jumped from {before:?} to {:?}",
            next_sample[0]
        );
        let mut drain = [[0.25_f32, -0.15_f32]; mixer::FADE * 2];
        transition.process(&mut drain);
        assert_eq!(transition.fade, mixer::FADE);
        assert!(transition.queued.is_none());
        assert!(transition.current.coeff_equal(&third_bank));
        assert!(transition.current.gain_equal(&third_bank));
    }

    #[test]
    fn engine_reset_keeps_drr_compensation_active() {
        use crate::{BinauralEngine, ObjectSlice, SceneFrame};
        use std::sync::Arc;

        let mut config = BinauralConfig::reference();
        config.block_frames = 64;
        config.hybrid.drr_fr_comp = 1.;
        let slot = Arc::new(crate::AtomicHeadPoseSlot::default());
        let mut engine = BinauralEngine::new(config, slot).unwrap();
        assert!(!engine.drr_comp.is_bypassed());
        engine.reset();
        assert!(!engine.drr_comp.is_bypassed());

        let pcm = [1.0_f32; 64];
        let object = ObjectSlice {
            slot_id: 1,
            generation: 1,
            raw_xyz_m: [0., 1., 0.],
            gain: 1.,
            pcm: &pcm,
        };
        let scene = SceneFrame {
            seq: 0,
            frames: 64,
            objects: std::slice::from_ref(&object),
            beds: &[],
            lfe: None,
            discontinuity: false,
        };
        let mut left = [0.; 64];
        let mut right = [0.; 64];
        engine.process_block(&scene, &mut left, &mut right).unwrap();
        assert!(left.iter().chain(&right).all(|sample| sample.is_finite()));
    }

    struct PassthroughMeasuredRoom;

    impl crate::room::MeasuredRoom for PassthroughMeasuredRoom {
        fn reset(&mut self) {}

        fn tail_frames(&self) -> usize {
            0
        }

        fn process(&mut self, _stereo: &mut [[f32; 2]]) {}
    }

    fn render_for_bit_exact_test(
        mut config: BinauralConfig,
        scene: &crate::SceneFrame<'_>,
    ) -> Vec<[f32; 2]> {
        config.block_frames = scene.frames;
        let mut engine = crate::BinauralEngine::with_room(
            config,
            std::sync::Arc::default(),
            Some(Box::new(PassthroughMeasuredRoom)),
        )
        .unwrap();
        let mut left = vec![f32::NAN; scene.frames];
        let mut right = vec![f32::NAN; scene.frames];
        engine.process_block(scene, &mut left, &mut right).unwrap();
        left.into_iter().zip(right).map(|(l, r)| [l, r]).collect()
    }

    #[test]
    fn plan1_controls_leave_crossfeed_measured_brir_and_lfe_bit_exact() {
        use crate::{BinauralMode, ObjectSlice, SceneFrame};

        let pcm = [0.25_f32; 64];
        let object = ObjectSlice {
            slot_id: 1,
            generation: 1,
            raw_xyz_m: [0., 1., 0.],
            gain: 1.,
            pcm: &pcm,
        };
        let scene = SceneFrame {
            seq: 0,
            frames: pcm.len(),
            objects: std::slice::from_ref(&object),
            beds: &[],
            lfe: None,
            discontinuity: false,
        };

        for mode in [
            BinauralMode::ReferenceCrossfeed,
            BinauralMode::MeasuredControlRoomBrir,
        ] {
            let mut baseline = BinauralConfig::reference();
            baseline.mode = mode;
            let mut enabled = baseline.clone();
            enabled.hybrid.drr_fr_comp = 1.;
            enabled.hybrid.preference_tilt_db_per_oct = -0.8;
            assert_eq!(
                render_for_bit_exact_test(baseline, &scene),
                render_for_bit_exact_test(enabled, &scene),
                "Plan 1 controls changed {mode:?} output"
            );
        }

        let lfe_scene = SceneFrame {
            objects: &[],
            lfe: Some(&pcm),
            ..scene
        };
        let mut baseline = BinauralConfig::reference();
        baseline.mode = BinauralMode::DynamicHybridSpatial;
        let mut enabled = baseline.clone();
        enabled.hybrid.drr_fr_comp = 1.;
        enabled.hybrid.preference_tilt_db_per_oct = -0.8;
        assert_eq!(
            render_for_bit_exact_test(baseline, &lfe_scene),
            render_for_bit_exact_test(enabled, &lfe_scene),
            "Plan 1 controls changed isolated LFE output"
        );
    }
}
