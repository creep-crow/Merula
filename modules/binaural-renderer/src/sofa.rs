//! Read the 48 kHz, canonical listener, two-receiver SimpleFreeFieldHRIR subset.
//! Complete file parsing, diffuse EQ and minimum-phase conversion before starting audio.
use crate::{
    BinauralError, HrtfProvider,
    hrtf::{Kernel, TAPS},
    profile_file::ProfileKind,
};
use rustfft::{FftPlanner, num_complex::Complex32 as C};
use std::f32::consts::TAU;
const LEAF_SIZE: usize = 16;
const STACK_CAP: usize = 32;
// Safety margin on squared chord distance bounds to account for f32 unit-vector
// norm rounding (~1e-7) so pruning never skips a true neighbour or distance tie.
const PRUNE_SLACK: f32 = 1e-5;

#[derive(Clone, Copy)]
struct KdNode {
    split: f32,
    right_or_start: u32,
    count: u16,
    axis: u8,
}

pub struct Profile {
    dirs: Vec<[f32; 3]>,
    kernels: Vec<Kernel>,
    nodes: Vec<KdNode>,
}
fn invalid(reason: &str) -> BinauralError {
    BinauralError::SofaLoadFailed(reason.into())
}

fn build_kdtree(raw_dirs: &[[f32; 3]]) -> (Vec<[f32; 3]>, Vec<KdNode>, Vec<usize>) {
    fn build_node(
        raw_dirs: &[[f32; 3]],
        order: &mut [usize],
        start: usize,
        end: usize,
        nodes: &mut Vec<KdNode>,
    ) {
        let len = end - start;
        if len <= LEAF_SIZE {
            nodes.push(KdNode {
                split: 0.,
                right_or_start: start as u32,
                count: len as u16,
                axis: 0,
            });
            return;
        }
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for &idx in &order[start..end] {
            let p = raw_dirs[idx];
            for a in 0..3 {
                min[a] = min[a].min(p[a]);
                max[a] = max[a].max(p[a]);
            }
        }
        let mut axis = 0usize;
        let mut best_span = max[0] - min[0];
        for a in 1..3 {
            let span = max[a] - min[a];
            if span > best_span {
                best_span = span;
                axis = a;
            }
        }
        let mid = start + len / 2;
        order[start..end].select_nth_unstable_by(mid - start, |&a, &b| {
            raw_dirs[a][axis].total_cmp(&raw_dirs[b][axis])
        });
        let split = raw_dirs[order[mid]][axis];
        let node_idx = nodes.len();
        nodes.push(KdNode {
            split,
            right_or_start: 0,
            count: 0,
            axis: axis as u8,
        });
        build_node(raw_dirs, order, start, mid, nodes);
        let right_idx = nodes.len() as u32;
        nodes[node_idx].right_or_start = right_idx;
        build_node(raw_dirs, order, mid, end, nodes);
    }

    let m = raw_dirs.len();
    let mut order: Vec<usize> = (0..m).collect();
    let mut nodes = Vec::with_capacity((m / LEAF_SIZE * 2).max(1) + 2);
    build_node(raw_dirs, &mut order, 0, m, &mut nodes);
    let dirs = order.iter().map(|&i| raw_dirs[i]).collect();
    (dirs, nodes, order)
}

fn nearest_dir(nodes: &[KdNode], dirs: &[[f32; 3]], order: &[usize], p: [f32; 3]) -> usize {
    let mut stack = [(0u32, 0.0f32); STACK_CAP];
    let mut sp = 0usize;
    let mut cur = 0usize;
    let mut best_dot = f32::NEG_INFINITY;
    let mut best_orig = 0usize;
    loop {
        let node = nodes[cur];
        if node.count > 0 {
            let start = node.right_or_start as usize;
            let end = start + node.count as usize;
            for i in start..end {
                let d = dot(dirs[i], p);
                if d > best_dot || (d == best_dot && order[i] > best_orig) {
                    best_dot = d;
                    best_orig = order[i];
                }
            }
            loop {
                if sp == 0 {
                    return best_orig;
                }
                sp -= 1;
                let (next, min_sq) = stack[sp];
                let bound_sq = 2. * (1. - best_dot).max(0.) + PRUNE_SLACK;
                if min_sq <= bound_sq {
                    cur = next as usize;
                    break;
                }
            }
        } else {
            let diff = p[node.axis as usize] - node.split;
            let left = cur + 1;
            let right = node.right_or_start as usize;
            let (near, far) = if diff <= 0. {
                (left, right)
            } else {
                (right, left)
            };
            let diff_sq = diff * diff;
            let bound_sq = 2. * (1. - best_dot).max(0.) + PRUNE_SLACK;
            if diff_sq <= bound_sq && sp < STACK_CAP {
                stack[sp] = (far as u32, diff_sq);
                sp += 1;
            }
            cur = near;
        }
    }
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
        let mut raw_dirs = Vec::with_capacity(m);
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
            raw_dirs.push(p);
        }
        let (dirs, nodes, order) = build_kdtree(&raw_dirs);
        drop(raw_dirs);
        // Approximate each solid angle by its cells on an equal-area Fibonacci grid.
        let mut weights = vec![0.; m];
        for i in 0..2048 {
            let p = unit(
                i as f32 * TAU * 0.618034,
                (1. - (i as f32 + 0.5) / 1024.).asin(),
            );
            let index = nearest_dir(&nodes, &dirs, &order, p);
            weights[index] += 1. / 4096.;
        }
        let n = (taps.max(TAPS) * 8).next_power_of_two();
        let half = n / 2 + 1;
        let mut planner = FftPlanner::new();
        let fft = planner.plan_fft_forward(n);
        let mut fft_buf = vec![C::default(); n];
        let mut fft_scratch = vec![C::default(); fft.get_inplace_scratch_len()];
        let mut mags = vec![0.; 2 * m * half];
        let mut ctf = vec![0.; half];
        for (j, ir) in file.data_ir.values.chunks_exact(taps).enumerate() {
            fft_buf.fill(C::default());
            for (x, y) in fft_buf.iter_mut().zip(ir) {
                x.re = *y;
            }
            fft.process_with_scratch(&mut fft_buf, &mut fft_scratch);
            let w = weights[j / 2];
            let dst = &mut mags[j * half..(j + 1) * half];
            for k in 0..half {
                let v = fft_buf[k].norm();
                dst[k] = v;
                ctf[k] += w * v * v;
            }
        }
        drop(fft_buf);
        drop(fft_scratch);
        let ctf_norm: Vec<f32> = ctf.into_iter().map(|p| p.sqrt().max(1e-6)).collect();
        let mut mag_buf = vec![0.; n];
        let mut kernels = Vec::with_capacity(m);
        for &orig_i in &order {
            let mut h = Kernel::default();
            for (ear, k) in h.ears.iter_mut().enumerate() {
                let j = orig_i * 2 + ear;
                let ir = &file.data_ir.values[j * taps..(j + 1) * taps];
                let max = ir.iter().map(|x| x.abs()).fold(0., f32::max);
                if max < 1e-12 {
                    return Err(invalid("Silent HRIR"));
                }
                let onset = ir.iter().position(|x| x.abs() >= 0.15 * max).unwrap() as f32;
                h.itd += (if ear == 1 { 1. } else { -1. }) * (onset + delays[j % delays.len()]);
                let src = &mags[j * half..(j + 1) * half];
                mag_buf[0] = (src[0] / ctf_norm[0]).min(8.);
                mag_buf[n / 2] = (src[n / 2] / ctf_norm[n / 2]).min(8.);
                for bin in 1..n / 2 {
                    let v = (src[bin] / ctf_norm[bin]).min(8.);
                    mag_buf[bin] = v;
                    mag_buf[n - bin] = v;
                }
                let fir = crate::hptf::minimum_phase_with_planner(&mut planner, &mag_buf, TAPS);
                for (x, y) in k.iter_mut().zip(fir) {
                    *x = y * std::f32::consts::FRAC_1_SQRT_2;
                }
            }
            if !h.itd.is_finite() || h.itd.abs() > 64. {
                return Err(invalid("Implausible ITD"));
            }
            kernels.push(h);
        }
        Ok(Self {
            dirs,
            kernels,
            nodes,
        })
    }
    pub(crate) fn kernel(&self, az: f32, el: f32, radius: f32) -> Kernel {
        let p = unit(az, el);
        // A hard cut at the third neighbour drops a finite coefficient at
        // every tie, even on the median plane of a perfectly symmetric grid.
        // Taper to zero at a continuous support radius and include all ties.
        let distance = |q| (1. - dot(q, p)).max(1e-7);
        let mut best = [f32::INFINITY; 4];
        let mut stack = [(0u32, 0.0f32); STACK_CAP];
        let mut sp = 0usize;
        let mut cur = 0usize;
        'pass1: loop {
            let node = self.nodes[cur];
            if node.count > 0 {
                let start = node.right_or_start as usize;
                let end = start + node.count as usize;
                for &q in &self.dirs[start..end] {
                    let mut entry = distance(q);
                    if entry < best[3] {
                        for b in &mut best {
                            if entry < *b {
                                std::mem::swap(b, &mut entry);
                            }
                        }
                    }
                }
                loop {
                    if sp == 0 {
                        break 'pass1;
                    }
                    sp -= 1;
                    let (next, min_sq) = stack[sp];
                    if min_sq <= 2. * best[3] + PRUNE_SLACK {
                        cur = next as usize;
                        break;
                    }
                }
            } else {
                let diff = p[node.axis as usize] - node.split;
                let left = cur + 1;
                let right = node.right_or_start as usize;
                let (near, far) = if diff <= 0. {
                    (left, right)
                } else {
                    (right, left)
                };
                let diff_sq = diff * diff;
                if diff_sq <= 2. * best[3] + PRUNE_SLACK && sp < STACK_CAP {
                    stack[sp] = (far as u32, diff_sq);
                    sp += 1;
                }
                cur = near;
            }
        }
        let edge = best[3].max(best[0] * 1.25);
        let edge_sq = 2. * edge + PRUNE_SLACK;
        let mut h = Kernel::default();
        let mut total = 0.;
        sp = 0;
        cur = 0;
        loop {
            let node = self.nodes[cur];
            if node.count > 0 {
                let start = node.right_or_start as usize;
                let end = start + node.count as usize;
                for i in start..end {
                    let d = distance(self.dirs[i]);
                    if d >= edge {
                        continue;
                    }
                    let w = (1. / d - 1. / edge).powi(2);
                    let k = &self.kernels[i];
                    total += w;
                    h.itd += w * k.itd;
                    for (x, y) in h.ears.iter_mut().flatten().zip(k.ears.iter().flatten()) {
                        *x += w * y;
                    }
                }
                if sp == 0 {
                    break;
                }
                sp -= 1;
                cur = stack[sp].0 as usize;
            } else {
                let diff = p[node.axis as usize] - node.split;
                let left = cur + 1;
                let right = node.right_or_start as usize;
                let (near, far) = if diff <= 0. {
                    (left, right)
                } else {
                    (right, left)
                };
                if diff * diff <= edge_sq && sp < STACK_CAP {
                    stack[sp] = (far as u32, 0.);
                    sp += 1;
                }
                cur = near;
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

    fn brute_force_kernel(entries: &[([f32; 3], Kernel)], az: f32, el: f32, radius: f32) -> Kernel {
        let p = unit(az, el);
        let distance = |q| (1. - dot(q, p)).max(1e-7);
        let mut best = [f32::INFINITY; 4];
        for (q, _) in entries {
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
        for (q, k) in entries {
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

    fn synthetic_grid(m: usize) -> Vec<([f32; 3], Kernel)> {
        let dirs: Vec<[f32; 3]> = if m == 6 {
            vec![
                [1., 0., 0.],
                [-1., 0., 0.],
                [0., 1., 0.],
                [0., -1., 0.],
                [0., 0., 1.],
                [0., 0., -1.],
            ]
        } else {
            (0..m)
                .map(|i| {
                    let y = 1. - (2. * i as f32 + 1.) / m as f32;
                    let el = y.clamp(-1., 1.).asin();
                    let az = i as f32 * TAU * 0.618034;
                    unit(az, el)
                })
                .collect()
        };
        dirs.into_iter()
            .enumerate()
            .map(|(i, q)| {
                let mut k = Kernel {
                    itd: 18. * q[1] + 0.25 * q[2],
                    ..Kernel::default()
                };
                for (ear, taps) in k.ears.iter_mut().enumerate() {
                    for (tap, slot) in taps.iter_mut().enumerate() {
                        let phase = (i as f32 * 0.13 + tap as f32 * 0.37 + ear as f32 * 1.1).sin();
                        *slot = phase / (1. + tap as f32 * 0.25);
                    }
                }
                (q, k)
            })
            .collect()
    }

    fn profile_from_entries(entries: &[([f32; 3], Kernel)]) -> Profile {
        let raw_dirs: Vec<[f32; 3]> = entries.iter().map(|(q, _)| *q).collect();
        let (dirs, nodes, order) = build_kdtree(&raw_dirs);
        let kernels = order.iter().map(|&i| entries[i].1).collect();
        Profile {
            dirs,
            kernels,
            nodes,
        }
    }

    fn max_kernel_diff(a: &Kernel, b: &Kernel) -> f32 {
        let mut err = (a.itd - b.itd).abs();
        for (x, y) in a.ears.iter().flatten().zip(b.ears.iter().flatten()) {
            err = err.max((x - y).abs());
        }
        err
    }

    #[test]
    fn kdtree_kernel_matches_brute_force_across_grid_sizes_ties_and_poles() {
        let mut queries = vec![
            (0.0_f32, 0.0_f32),
            (0., FRAC_PI_2),
            (0., -FRAC_PI_2),
            (0., 45_f32.to_radians()),
            (0., -45_f32.to_radians()),
            (std::f32::consts::PI, 45_f32.to_radians()),
            (FRAC_PI_2, 0.),
            (-FRAC_PI_2, 0.),
            (0.001_f32.to_radians(), 45_f32.to_radians()),
            ((-0.001_f32).to_radians(), 45_f32.to_radians()),
        ];
        // Deterministic pseudo-random directions across the sphere.
        let mut seed = 0x1234_5678_u32;
        for _ in 0..200 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let u = (seed >> 8) as f32 / (1u32 << 24) as f32;
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let v = (seed >> 8) as f32 / (1u32 << 24) as f32;
            let az = (u * 2. - 1.) * std::f32::consts::PI;
            let el = (v * 2. - 1.).asin();
            queries.push((az, el));
        }
        for m in [1, 3, 6, 793, 2702, 8192] {
            let entries = synthetic_grid(m);
            let profile = profile_from_entries(&entries);
            let mut max_tap_err = 0.0_f32;
            let mut max_itd_sec_err = 0.0_f32;
            for &(az, el) in &queries {
                let got = profile.kernel(az, el, 0.092);
                let expected = brute_force_kernel(&entries, az, el, 0.092);
                let itd_sample_err = (got.itd - expected.itd).abs();
                let itd_ulp_bound = 4. * f32::EPSILON * expected.itd.abs().max(1.);
                assert!(
                    itd_sample_err <= itd_ulp_bound,
                    "ITD sample mismatch at M={m} ({az}, {el}): err {itd_sample_err:e} > {itd_ulp_bound:e}"
                );
                max_itd_sec_err = max_itd_sec_err.max(itd_sample_err / 48000.);
                for (x, y) in got
                    .ears
                    .iter()
                    .flatten()
                    .zip(expected.ears.iter().flatten())
                {
                    max_tap_err = max_tap_err.max((x - y).abs());
                }
            }
            assert!(
                max_tap_err < 1e-6 && max_itd_sec_err < 1e-6,
                "k-d tree mismatch at M={m}: max tap err {max_tap_err:e}, max itd err {max_itd_sec_err:e} s"
            );
        }
    }

    #[test]
    fn load_voronoi_weights_and_equalized_kernels_match_brute_force() {
        // 1. Verify Voronoi weights on a dense M = 8,192 grid.
        let dense_dirs: Vec<[f32; 3]> = synthetic_grid(8192).into_iter().map(|(q, _)| q).collect();
        let (dirs, nodes, order) = build_kdtree(&dense_dirs);
        let mut kd_weights = vec![0.0_f32; dense_dirs.len()];
        let mut bf_weights = vec![0.0_f32; dense_dirs.len()];
        for i in 0..2048 {
            let p = unit(
                i as f32 * TAU * 0.618034,
                (1. - (i as f32 + 0.5) / 1024.).asin(),
            );
            kd_weights[nearest_dir(&nodes, &dirs, &order, p)] += 1. / 4096.;
            let bf_idx = dense_dirs
                .iter()
                .enumerate()
                .max_by(|a, b| dot(*a.1, p).total_cmp(&dot(*b.1, p)))
                .unwrap()
                .0;
            bf_weights[bf_idx] += 1. / 4096.;
        }
        let max_w_err = kd_weights
            .iter()
            .zip(&bf_weights)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_w_err < 1e-6,
            "Voronoi weight mismatch at M=8192: {max_w_err:e}"
        );

        // 2. Verify Profile::load equalized kernels against the two-FFT brute-force reference.
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/phase0.sofa");
        let loaded = Profile::load(path).unwrap();
        let bytes = ProfileKind::Sofa.read(path).unwrap();
        let file = sofar::reader::Hrtf::from_bytes(&bytes).unwrap();
        let m = file.m() as usize;
        let taps = file.n() as usize;
        let delays = &file.data_delay.values;
        let raw_dirs: Vec<[f32; 3]> = file
            .source_position
            .values
            .chunks_exact(3)
            .map(|xyz| unit(xyz[0].to_radians(), xyz[1].to_radians()))
            .collect();
        let mut weights = vec![0.0_f32; m];
        for i in 0..2048 {
            let p = unit(
                i as f32 * TAU * 0.618034,
                (1. - (i as f32 + 0.5) / 1024.).asin(),
            );
            let idx = raw_dirs
                .iter()
                .enumerate()
                .max_by(|a, b| dot(*a.1, p).total_cmp(&dot(*b.1, p)))
                .unwrap()
                .0;
            weights[idx] += 1. / 4096.;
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
        let mut ctf = vec![0.0_f32; n];
        for (i, ir) in file.data_ir.values.chunks_exact(taps).enumerate() {
            for (power, v) in ctf.iter_mut().zip(magnitude(ir)) {
                *power += weights[i / 2] * v * v;
            }
        }
        let mut bf_entries = Vec::with_capacity(m);
        for (i, &p) in raw_dirs.iter().enumerate() {
            let mut h = Kernel::default();
            for (ear, k) in h.ears.iter_mut().enumerate() {
                let j = i * 2 + ear;
                let ir = &file.data_ir.values[j * taps..(j + 1) * taps];
                let max = ir.iter().map(|x| x.abs()).fold(0., f32::max);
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
            bf_entries.push((p, h));
        }
        for &(az, el) in &[
            (0.0_f32, 0.0_f32),
            (FRAC_PI_2, 0.),
            (-FRAC_PI_2, 0.),
            (0., 45_f32.to_radians()),
            (0.7, -0.35),
            (-2.1, 0.55),
        ] {
            let got = loaded.kernel(az, el, 0.0875);
            let expected = brute_force_kernel(&bf_entries, az, el, 0.0875);
            let err = max_kernel_diff(&got, &expected);
            assert!(
                err < 1e-6,
                "Profile::load mismatch at ({az}, {el}): max abs error {err:e}"
            );
        }
    }

    #[test]
    #[ignore]
    fn bench_before_after_kdtree_and_voronoi() {
        use std::hint::black_box;
        use std::time::Instant;

        for &m in &[6usize, 793, 2702, 8192] {
            let entries = synthetic_grid(m);
            let profile = profile_from_entries(&entries);
            for &voices in &[16usize, 64] {
                let iters = if m == 8192 { 200 } else { 1000 };
                let moving_dirs: Vec<(f32, f32)> = (0..voices)
                    .map(|v| {
                        let az = (v as f32 * 0.37).sin() * std::f32::consts::PI;
                        let el = (v as f32 * 0.19).cos() * 1.2;
                        (az, el)
                    })
                    .collect();

                let t0 = Instant::now();
                let mut acc = 0.0_f32;
                for it in 0..iters {
                    let shift = it as f32 * 0.001;
                    for &(az, el) in &moving_dirs {
                        let k = brute_force_kernel(
                            black_box(&entries),
                            black_box(az + shift),
                            black_box(el),
                            0.0875,
                        );
                        acc += k.itd + k.ears[0][0];
                    }
                }
                let bf_us = t0.elapsed().as_secs_f64() * 1e6 / iters as f64;
                black_box(acc);

                let t1 = Instant::now();
                let mut acc2 = 0.0_f32;
                for it in 0..iters {
                    let shift = it as f32 * 0.001;
                    for &(az, el) in &moving_dirs {
                        let k = profile.kernel(black_box(az + shift), black_box(el), 0.0875);
                        acc2 += k.itd + k.ears[0][0];
                    }
                }
                let kd_us = t1.elapsed().as_secs_f64() * 1e6 / iters as f64;
                black_box(acc2);

                eprintln!(
                    "M={m:4} voices={voices:2} moving: brute_force={bf_us:8.2} us/block ({:5.2}%)  kdtree={kd_us:6.2} us/block ({:4.2}%)  speedup={:6.1}x",
                    bf_us / 100.,
                    kd_us / 100.,
                    bf_us / kd_us
                );
            }
        }

        // Voronoi benchmark at M = 8,192
        let raw_dirs: Vec<[f32; 3]> = synthetic_grid(8192).into_iter().map(|(q, _)| q).collect();
        let t0 = Instant::now();
        let mut bf_w = vec![0.0_f32; raw_dirs.len()];
        for i in 0..2048 {
            let p = unit(
                i as f32 * TAU * 0.618034,
                (1. - (i as f32 + 0.5) / 1024.).asin(),
            );
            let idx = raw_dirs
                .iter()
                .enumerate()
                .max_by(|a, b| dot(*a.1, p).total_cmp(&dot(*b.1, p)))
                .unwrap()
                .0;
            bf_w[idx] += 1. / 4096.;
        }
        let bf_voronoi_ms = t0.elapsed().as_secs_f64() * 1e3;
        black_box(&bf_w);

        let t1 = Instant::now();
        let (dirs, nodes, order) = build_kdtree(black_box(&raw_dirs));
        let mut kd_w = vec![0.0_f32; raw_dirs.len()];
        for i in 0..2048 {
            let p = unit(
                i as f32 * TAU * 0.618034,
                (1. - (i as f32 + 0.5) / 1024.).asin(),
            );
            let idx = nearest_dir(&nodes, &dirs, &order, p);
            kd_w[idx] += 1. / 4096.;
        }
        let kd_voronoi_ms = t1.elapsed().as_secs_f64() * 1e3;
        black_box(&kd_w);
        eprintln!(
            "Voronoi M=8192: brute_force={bf_voronoi_ms:.2} ms  kdtree(build+2048)={kd_voronoi_ms:.2} ms  speedup={:.1}x",
            bf_voronoi_ms / kd_voronoi_ms
        );
    }
}
