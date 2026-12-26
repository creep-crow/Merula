//! Read the 48 kHz, canonical listener, two-receiver SimpleFreeFieldHRIR subset.
//! Complete file parsing, diffuse EQ and minimum-phase conversion before starting audio.
use crate::{
    BinauralError, HrtfProvider,
    hrtf::{Kernel, TAPS},
};
use rustfft::{FftPlanner, num_complex::Complex32 as C};
use std::f32::consts::TAU;
pub struct Profile(Vec<([f32; 3], Kernel)>);
fn invalid(reason: &str) -> BinauralError {
    BinauralError::SofaLoadFailed(reason.into())
}
impl Profile {
    pub fn load(path: &str) -> Result<Self, BinauralError> {
        if std::fs::metadata(path)
            .map_err(|e| invalid(&e.to_string()))?
            .len()
            > 128 << 20
        {
            return Err(invalid("SOFA file too large"));
        }
        let file = sofar::reader::Hrtf::open(path).map_err(|e| invalid(&e.to_string()))?;
        let m = file.m() as usize;
        let taps = file.n() as usize;
        let delays = &file.data_delay.values;
        if file.get_attribute("SOFAConventions") != Some("SimpleFreeFieldHRIR")
            || file.r() != 2
            || file.e() != 1
            || file.data_sampling_rate.values != [48000.]
            || !(1..=8192).contains(&m)
            || !(1..=2048).contains(&taps)
            || file.source_position.values.len() != 3 * m
            || file.data_ir.values.len() != 2 * taps * m
            || !(delays.len() == 2 || delays.len() == 2 * m)
            || !delays.iter().all(|x| x.is_finite())
            || !file
                .data_ir
                .values
                .iter()
                .all(|x| x.is_finite() && x.abs() < 1e6)
            || file.listener_view.values != [1., 0., 0.]
            || file.listener_up.values != [0., 0., 1.]
            || file.listener_position.values != [0., 0., 0.]
        {
            return Err(invalid(
                "Expected finite 48 kHz SimpleFreeFieldHRIR with a canonical listener",
            ));
        }
        let spherical = match file
            .source_position
            .attributes
            .get("Type")
            .map(String::as_str)
        {
            Some("spherical") => true,
            Some("cartesian") => false,
            _ => return Err(invalid("Unknown coordinate type")),
        };
        let mut dir = Vec::with_capacity(m);
        for xyz in file.source_position.values.chunks_exact(3) {
            let (x, y, z) = (xyz[0], xyz[1], xyz[2]);
            let p = if spherical && z > 0. {
                unit(x.to_radians(), y.to_radians())
            } else if !spherical {
                let r = x.hypot(y).hypot(z);
                [x / r, y / r, z / r]
            } else {
                return Err(invalid("Invalid source radius"));
            };
            if !dot(p, p).is_finite() || dot(p, p) < 0.99 {
                return Err(invalid("Invalid source direction"));
            }
            dir.push(p);
        }
        // Approximate each solid angle by its cells on an equal-area Fibonacci grid.
        let mut weights = vec![0.; m];
        for i in 0..2048 {
            let p = unit(
                i as f32 * TAU * 0.618034,
                (1. - (i as f32 + 0.5) / 1024.).asin(),
            );
            let index = dir
                .iter()
                .enumerate()
                .max_by(|a, b| dot(*a.1, p).total_cmp(&dot(*b.1, p)))
                .unwrap()
                .0;
            weights[index] += 1. / 4096.;
        }
        let n = (taps.max(TAPS) * 8).next_power_of_two();
        let fft = FftPlanner::new().plan_fft_forward(n);
        let magnitude = |ir: &[f32]| {
            let mut h = vec![C::default(); n];
            for (x, y) in h.iter_mut().zip(ir) {
                x.re = *y;
            }
            fft.process(&mut h);
            h.into_iter().map(|x| x.norm()).collect::<Vec<_>>()
        };
        let mut ctf = vec![0.; n];
        for (i, ir) in file.data_ir.values.chunks_exact(taps).enumerate() {
            for (power, v) in ctf.iter_mut().zip(magnitude(ir)) {
                *power += weights[i / 2] * v * v;
            }
        }
        let mut table = Vec::with_capacity(m);
        for (i, p) in dir.into_iter().enumerate() {
            let mut h = Kernel::default();
            for (ear, k) in h.ears.iter_mut().enumerate() {
                let j = i * 2 + ear;
                let ir = &file.data_ir.values[j * taps..(j + 1) * taps];
                let max = ir.iter().map(|x| x.abs()).fold(0., f32::max);
                if max < 1e-12 {
                    return Err(invalid("Silent HRIR"));
                }
                let onset = ir.iter().position(|x| x.abs() >= 0.15 * max).unwrap() as f32;
                h.itd += (if ear == 1 { 1. } else { -1. }) * (onset + delays[j % delays.len()]);
                let mut mag = magnitude(ir);
                for (v, power) in mag.iter_mut().zip(&ctf) {
                    *v = (*v / power.sqrt().max(1e-6)).min(8.);
                }
                for (x, y) in k.iter_mut().zip(crate::hptf::minimum_phase(&mag, TAPS)) {
                    *x = y * std::f32::consts::FRAC_1_SQRT_2;
                }
            }
            if !h.itd.is_finite() || h.itd.abs() > 64. {
                return Err(invalid("Implausible ITD"));
            }
            table.push((p, h));
        }
        Ok(Self(table))
    }
    pub(crate) fn kernel(&self, az: f32, el: f32, radius: f32) -> Kernel {
        let p = unit(az, el);
        let mut best = [(f32::INFINITY, 0); 3];
        for (i, (q, _)) in self.0.iter().enumerate() {
            let mut entry = ((1. - dot(*q, p)).max(1e-7), i);
            for b in &mut best {
                if entry.0 < b.0 {
                    std::mem::swap(b, &mut entry);
                }
            }
        }
        let mut h = Kernel::default();
        let total = best.iter().map(|b| 1. / b.0).sum::<f32>();
        for (d, i) in best {
            let w = 1. / d / total;
            let k = &self.0[i].1;
            h.itd += w * k.itd;
            for (x, y) in h.ears.iter_mut().flatten().zip(k.ears.iter().flatten()) {
                *x += w * y;
            }
        }
        h.itd *= radius / 0.0875;
        h
    }
}
fn unit(az: f32, el: f32) -> [f32; 3] {
    [az.cos() * el.cos(), az.sin() * el.cos(), el.sin()]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
impl HrtfProvider for Profile {
    fn sample_rate(&self) -> u32 {
        48000
    }
    fn min_phase_taps(&self) -> usize {
        TAPS
    }
    fn magls_decoder_matrix(&self, _: u8) -> Option<&[f32]> {
        None
    }
    fn lookup_dtf_min_phase(
        &self,
        az: f32,
        el: f32,
        radius: f32,
        l: &mut [f32],
        r: &mut [f32],
    ) -> f32 {
        let h = self.kernel(az, el, radius);
        for (out, ear) in [l, r].into_iter().zip(h.ears) {
            out.fill(0.);
            for (a, b) in out.iter_mut().zip(ear) {
                *a = b;
            }
        }
        h.itd / 48000.
    }
}
