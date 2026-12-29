//! Static measured-mode trim against the same independent 7.1.4 beds and
//! four direct sources as the dry spatial calibration. The response can be
//! much longer than the dry kernels: integrate a complete, zero-padded IR.
//! Sum the projected responses before squaring to retain cross terms between
//! two or three virtual speakers excited by a single source.
use super::{invalid, projection::Projection};
use crate::{
    BedChannel, BinauralConfig, BinauralError, HeadPose, calibration::pink_weight, cartesian,
    crossfeed::Crossfeed,
};
use realfft::RealFftPlanner;

pub(super) fn measure(
    projection: &mut Projection,
    ir: &[[Vec<f32>; 2]],
) -> Result<f32, BinauralError> {
    let frames = ir.iter().flatten().map(Vec::len).max().unwrap_or(0);
    let n = frames.max(4096).next_power_of_two();
    let fft = RealFftPlanner::<f64>::new().plan_fft_forward(n);
    let mut samples = fft.make_input_vec();
    let mut bins = fft.make_output_vec();
    let mut scratch = fft.make_scratch_vec();
    let weights: Vec<_> = (0..bins.len()).map(|i| pink_weight(i, n)).collect();
    let mut power = |samples: &mut [f64]| -> Result<f64, BinauralError> {
        fft.process_with_scratch(samples, &mut bins, &mut scratch)
            .map_err(|_| invalid("BRIR calibration FFT failed"))?;
        Ok(bins
            .iter()
            .zip(&weights)
            .map(|(h, w)| h.norm_sqr() * w)
            .sum())
    };

    let pose = HeadPose::default();
    let crossfeed = BinauralConfig::default().crossfeed;
    let mut pulse = vec![[0.; 2]; 4096];
    let mut planes = vec![vec![0.]; ir.len()];
    let mut reference = 0.;
    let mut measured = 0.;
    let beds = BedChannel::BED_714
        .into_iter()
        .filter(|&bed| bed != BedChannel::LowFrequency)
        .map(|bed| (bed.direction(), Some(bed)));
    let objects = [(45_f64, 15_f64), (-45., -15.), (135., -15.), (-135., 15.)]
        .into_iter()
        .map(|(az, el)| (cartesian(az.to_radians(), el.to_radians(), 1.), None));
    for (ray, bed) in beds.chain(objects) {
        let pan = match bed {
            Some(BedChannel::FrontLeft) => 1.,
            Some(BedChannel::FrontRight) => -1.,
            _ => -ray[0] as f32,
        };
        pulse.fill([0.; 2]);
        pulse[0] = [((1. + pan) * 0.5).sqrt(), ((1. - pan) * 0.5).sqrt()];
        Crossfeed::default().process(&mut pulse, &crossfeed);

        let direction = bed.map_or(ray, |channel| projection.bed(channel));
        let basis = projection.pan(&pose, direction);
        for input in &mut planes {
            input[0] = 0.;
        }
        for &(row, w) in &basis.weights[..basis.len] {
            planes[row][0] = w;
        }
        projection.distribute(&pose, &mut planes, 1);
        for ear in 0..2 {
            samples.fill(0.);
            for (x, frame) in samples.iter_mut().zip(&pulse) {
                *x = f64::from(frame[ear]);
            }
            reference += power(&mut samples)?;
            samples.fill(0.);
            for (column, input) in ir.iter().zip(&planes) {
                let weight = f64::from(input[0]);
                if weight > 0. {
                    for (sample, &coefficient) in samples.iter_mut().zip(&column[ear]) {
                        *sample += weight * f64::from(coefficient);
                    }
                }
            }
            measured += power(&mut samples)?;
        }
    }
    projection.reset();
    if !reference.is_finite() || !measured.is_finite() || measured <= 1e-20 {
        return Err(invalid("Invalid BRIR calibration response"));
    }
    Ok((reference / measured).sqrt().min(10_f64.powf(6. / 20.)) as f32)
}
