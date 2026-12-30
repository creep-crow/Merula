//! Programme-independent spatial trim. The calibration programme is defined
//! by its spectrum and directions, so its gain is deterministic and independent
//! of the volume, playhead, room tail and the order in which tracks are heard.
use crate::{
    BedChannel, BinauralConfig, BinauralError, HeadPose, SAMPLE_RATE_HZ,
    assets::SpatialHead,
    crossfeed::Crossfeed,
    hoa_bus::{HoaBus, PREPARED_RADIUS, SourceState},
    hrtf::Kernel,
    spherical,
};
use realfft::{RealFftPlanner, num_complex::Complex64};
use std::f64::consts::TAU;

pub(crate) const N: usize = 1024;

// Squared magnitude of the two 48 kHz BS.1770 weighting sections applied to
// a pink spectrum (power density 1/f). Only ratios are needed.
pub(crate) fn pink_weight(bin: usize, n: usize) -> f64 {
    let hz = bin as f64 * SAMPLE_RATE_HZ as f64 / n as f64;
    if !(20.0..=20_000.).contains(&hz) {
        return 0.;
    }
    let z = Complex64::from_polar(1., -TAU * bin as f64 / n as f64);
    pink_weight_z(hz, z)
}

/// BS.1770 K-weighting power for a pink-noise spectral-density sample at an
/// arbitrary frequency. The FFT-facing helper above uses this same formula.
pub(crate) fn pink_weight_hz(hz: f64) -> f64 {
    if !(20.0..=20_000.).contains(&hz) {
        return 0.;
    }
    let z = Complex64::from_polar(1., -TAU * hz / SAMPLE_RATE_HZ as f64);
    pink_weight_z(hz, z)
}

fn pink_weight_z(hz: f64, z: Complex64) -> f64 {
    let mag = |a: f64, b: f64, c: f64| (a + z * (b + z * c)).norm_sqr();
    let shelf = mag(1.53512485958697, -2.69169618940638, 1.19839281085285)
        / mag(1., -1.69065929318241, 0.73248077421585);
    let high_pass = mag(1., -2., 1.) / mag(1., -1.99004745483398, 0.99007225036621);
    shelf * high_pass / hz
}

/// Control thread only. An independent unit pulse at each directional 7.1.4
/// bed position and four off-grid direct positions gives the expected sum of
/// powers for uncorrelated sources. Use the default M/S reference, retaining
/// the user's ability to change crossfeed, room and LFE trims independently.
pub(crate) fn matched_gain(
    head: &SpatialHead,
    bus: &mut HoaBus,
    order: u8,
) -> Result<f32, BinauralError> {
    let error = || BinauralError::InvalidConfig("Invalid spatial calibration response".into());
    let fft = RealFftPlanner::<f64>::new().plan_fft_forward(N);
    let mut buf = fft.make_input_vec();
    let mut bins = fft.make_output_vec();
    let mut scratch = fft.make_scratch_vec();
    let weights: Vec<_> = (0..bins.len()).map(|bin| pink_weight(bin, N)).collect();
    let mut power = |frames: &[[f32; 2]]| -> Result<f64, BinauralError> {
        let mut sum = 0.;
        for ear in 0..2 {
            for (to, from) in buf.iter_mut().zip(frames) {
                *to = f64::from(from[ear]);
            }
            fft.process_with_scratch(&mut buf, &mut bins, &mut scratch)
                .map_err(|_| error())?;
            sum += bins
                .iter()
                .zip(&weights)
                .map(|(h, w)| h.norm_sqr() * w)
                .sum::<f64>();
        }
        Ok(sum)
    };
    let mut dry = 0.;
    let mut reference = 0.;
    let mut x = vec![0.; N];
    x[0] = 1.;
    let mut out = vec![[0.; 2]; N];
    let crossfeed = BinauralConfig::default().crossfeed;
    let beds = BedChannel::BED_714
        .into_iter()
        .filter(|&b| b != BedChannel::LowFrequency)
        .map(|b| {
            let [az, el, _] = spherical(b.direction());
            (az as f32, el as f32, Some(b))
        });
    let objects = [(45_f32, 15_f32), (-45., -15.), (135., -15.), (-135., 15.)]
        .into_iter()
        .map(|(a, e)| (a.to_radians(), e.to_radians(), None));
    for (az, el, bed) in beds.chain(objects) {
        let side = az.sin() * el.cos();
        let pan = match bed {
            Some(BedChannel::FrontLeft) => 1.,
            Some(BedChannel::FrontRight) => -1.,
            _ => side,
        };
        out.fill([0.; 2]);
        out[0] = [((1. + pan) * 0.5).sqrt(), ((1. - pan) * 0.5).sqrt()];
        Crossfeed::default().process(&mut out, &crossfeed);
        reference += power(&out)?;
        out.fill([0.; 2]);
        if bed.is_some() {
            bus.reset();
            bus.begin(order, PREPARED_RADIUS, &HeadPose::default());
            bus.add(
                &mut SourceState::default(),
                &x,
                1.,
                [az, el],
                side,
                head.cues(az, el, side),
            );
            bus.finish_add(&mut out);
        } else {
            // Propagation is all-pass and cannot change the static power.
            let h = head.profile.as_deref().map_or_else(
                || Kernel::synthetic(az, el, PREPARED_RADIUS, None),
                |p| p.kernel(az, el, PREPARED_RADIUS),
            );
            for ((sample, l), r) in out.iter_mut().zip(h.ears[0]).zip(h.ears[1]) {
                *sample = [l, r];
            }
        }
        dry += power(&out)?;
    }
    if !dry.is_finite() || dry <= 1e-12 || !reference.is_finite() {
        return Err(error());
    }
    // A severe notch or an unusual sparse profile must not demand a large
    // boost. Keep calibration separate from the downstream true-peak guard.
    Ok((reference / dry).sqrt().min(10_f64.powf(3. / 20.)) as f32)
}
