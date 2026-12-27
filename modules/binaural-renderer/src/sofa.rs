//! Read the 48 kHz, canonical listener, two-receiver SimpleFreeFieldHRIR subset.
//! Complete file parsing, diffuse EQ and minimum-phase conversion before starting audio.
use crate::{
    BinauralError, HrtfProvider,
    hrtf::{Kernel, TAPS},
    profile_file::ProfileKind,
};
use rustfft::{FftPlanner, num_complex::Complex32 as C};
use std::f32::consts::TAU;
pub struct Profile(Vec<([f32; 3], Kernel)>);
fn invalid(reason: &str) -> BinauralError {
    BinauralError::SofaLoadFailed(reason.into())
}
impl Profile {
    pub fn load(path: &str) -> Result<Self, BinauralError> {
        let bytes = ProfileKind::Sofa
            .read(path)
            .map_err(|e| invalid(&e.to_string()))?;
        let file = sofar::reader::Hrtf::from_bytes(&bytes).map_err(|e| invalid(&e.to_string()))?;
        drop(bytes);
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
            if !xyz.iter().all(|v| v.is_finite()) {
                return Err(invalid("Non-finite source position"));
            }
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
        let mut planner = FftPlanner::new();
        let fft = planner.plan_fft_forward(n);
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
                let fir = crate::hptf::minimum_phase_with_planner(&mut planner, &mag, TAPS);
                for (x, y) in k.iter_mut().zip(fir) {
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
        // A hard cut at the third neighbour drops a finite coefficient at
        // every tie, even on the median plane of a perfectly symmetric grid.
        // Taper to zero at a continuous support radius and include all ties.
        let distance = |q| (1. - dot(q, p)).max(1e-7);
        let mut best = [f32::INFINITY; 4];
        for (q, _) in &self.0 {
            let mut entry = distance(*q);
            for b in &mut best {
                if entry < *b {
                    std::mem::swap(b, &mut entry);
                }
            }
        }
        let edge = best[3].max(best[0] * 1.25);
        let mut h = Kernel::default();
        let mut total = 0.;
        for (q, k) in &self.0 {
            let d = distance(*q);
            if d >= edge {
                continue;
            }
            let w = (1. / d - 1. / edge).powi(2);
            total += w;
            h.itd += w * k.itd;
            for (x, y) in h.ears.iter_mut().flatten().zip(k.ears.iter().flatten()) {
                *x += w * y;
            }
        }
        for tap in h.ears.iter_mut().flatten() {
            *tap /= total;
        }
        h.itd *= radius / (0.0875 * total);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{f32::consts::FRAC_PI_2, fs};

    #[test]
    fn symmetric_profile_stays_continuous_across_neighbour_ties() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/phase0.sofa");
        let profile = Profile::load(path).unwrap();
        for elevation in [-45_f32, 45.] {
            for azimuth in [-0.001_f32, 0., 0.001] {
                let mut l = [0.; TAPS];
                let mut r = [0.; TAPS];
                let seconds = profile.lookup_dtf_min_phase(
                    azimuth.to_radians(),
                    elevation.to_radians(),
                    0.0875,
                    &mut l,
                    &mut r,
                );
                let ild = 20. * (l.iter().sum::<f32>() / r.iter().sum::<f32>()).log10();
                assert!(
                    seconds.abs() < 1e-6 && ild.abs() < 0.01,
                    "ITD {seconds} s, ILD {ild} dB at {azimuth}°, {elevation}°"
                );
            }
        }
    }

    #[test]
    fn real_sofa_file_preserves_ear_order_and_fractional_delay_and_removes_common_colour() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/phase0.sofa");
        let profile = Profile::load(path).unwrap();
        assert_eq!(profile.sample_rate(), 48000);
        for (az, delay, left, right) in [
            (0., 0., 0.5, 0.5),
            (FRAC_PI_2, 15.5, 0.7, 0.1),
            (-FRAC_PI_2, -15.5, 0.1, 0.7),
        ] {
            let mut l = [0.; TAPS];
            let mut r = [0.; TAPS];
            let itd = profile.lookup_dtf_min_phase(az, 0., 0.0875, &mut l, &mut r);
            assert!((itd * 48000. - delay).abs() < 1e-4);
            // The fixture's two-tap colour is identical for all measurements.
            // Its total power is also constant, so the equalized filters are impulses.
            for (ear, gain) in [(l, left), (r, right)] {
                assert!((ear[0] - gain * 2.0_f32.sqrt()).abs() < 1e-5);
                assert!(ear[1..].iter().all(|v| v.abs() < 1e-5));
            }
        }
    }

    #[test]
    fn malformed_files_and_wrong_sample_rate_fail_closed() {
        let file = std::env::temp_dir().join(format!("merula-profile-{}.sofa", std::process::id()));
        let path = file.to_str().unwrap();
        let mut bytes = include_bytes!("../tests/data/phase0.sofa").to_vec();
        fs::write(&file, &bytes[..32]).unwrap();
        assert!(matches!(
            Profile::load(path),
            Err(BinauralError::SofaLoadFailed(_))
        ));
        let offset = bytes
            .windows(8)
            .position(|w| w == 48000f64.to_le_bytes())
            .unwrap();
        bytes[offset..offset + 8].copy_from_slice(&44100f64.to_le_bytes());
        fs::write(&file, &bytes).unwrap();
        assert!(matches!(
            Profile::load(path),
            Err(BinauralError::SofaLoadFailed(reason)) if reason.contains("48 kHz")
        ));
        fs::remove_file(file).unwrap();
    }
}
