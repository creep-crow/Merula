//! Impulcifer hrir.wav and hesuvi.wav have different, fixed track orders.
//! Both encode ear *pairs* per source, not WAVE speaker-mask positions.

use super::{BrirEmitter, MAX_VALUES, Result, invalid};
use crate::{
    SAMPLE_RATE_HZ, cartesian, sofa,
    wav::{FloatValidation, WavePolicy, parse_riff_wave},
};

// Speaker order in the prepared set: FL FR FC BL BR SL SR. Impulcifer
// models the back pair at ±150°. Its 16-channel export reserves 6,7 for
// LFE. Missing speakers are written as two zero tracks. HeSuVi reverses
// the right-hand speakers' ear order and splits the centre across tracks.
const AZIMUTH: [f64; 7] = [30., -30., 0., 150., -150., 90., -90.];
const IMPULCIFER: [[usize; 2]; 7] = [[0, 1], [2, 3], [4, 5], [8, 9], [10, 11], [12, 13], [14, 15]];
const HESUVI: [[usize; 2]; 7] = [[0, 1], [8, 7], [6, 13], [4, 5], [12, 11], [2, 3], [10, 9]];

const BRIR_WAVE_POLICY: WavePolicy<'static> = WavePolicy {
    max_bytes: crate::profile_file::MAX_PROFILE_BYTES as usize,
    allowed_channels: &[14, 16],
    sample_rate_range: 8_000..=192_000,
    frame_count_range: 1..=usize::MAX,
    float_validation: FloatValidation::MaxAbs(1e6),
};

/// Distinguish directional BRIRs from Croksor's legacy four-channel matrix
/// before decoding or allocating any sample arrays. Parsing still validates
/// the file and each sample when creating the prepared set.
pub fn is_multichannel_wav(bytes: &[u8]) -> bool {
    parse_riff_wave(bytes, &BRIR_WAVE_POLICY).is_ok()
}

pub(super) fn read(bytes: &[u8]) -> Result<Vec<BrirEmitter>> {
    let wave = parse_riff_wave(bytes, &BRIR_WAVE_POLICY).map_err(|e| invalid(e.to_string()))?;
    let frames = wave.frames();
    let rate = wave.sample_rate();
    let output = (frames * SAMPLE_RATE_HZ as usize).div_ceil(rate as usize);
    if output > MAX_VALUES / 14 {
        return Err(invalid("Resampled BRIR exceeds the decoded size limit"));
    }
    let order = if wave.channels() == 16 {
        IMPULCIFER
    } else {
        HESUVI
    };
    // Check every floating-point value, including the ignored LFE. Invalid
    // data must not become acceptable simply because a channel is muted.
    wave.validate_samples(BRIR_WAVE_POLICY.float_validation)
        .map_err(|e| invalid(e.to_string()))?;
    let mut emitters = Vec::new();
    let mut input = vec![0.; frames];
    let mut converter = sofa::RoomResampler::default();
    for (emitter, tracks) in order.into_iter().enumerate() {
        let mut ir = [Vec::new(), Vec::new()];
        let mut present = false;
        for (dest, track) in ir.iter_mut().zip(tracks) {
            wave.decode_channel(track, &mut input)
                .map_err(|e| invalid(e.to_string()))?;
            if input.iter().any(|&x| x != 0.) {
                present = true;
                dest.resize(output, 0.);
                converter
                    .convert(&input, rate, dest)
                    .map_err(|_| invalid("BRIR sample rate conversion failed"))?;
            }
        }
        if present {
            for ear in &mut ir {
                ear.resize(output, 0.);
            }
            emitters.push(BrirEmitter {
                direction: cartesian(AZIMUTH[emitter].to_radians(), 0., 1.),
                ir,
                measurement: 0,
                emitter,
            });
        }
    }
    Ok(emitters)
}

#[cfg(test)]
mod tests {
    use super::{is_multichannel_wav, read};

    fn make_wav(tag: u16, bits: u16, extensible: bool, sample_value: f32) -> Vec<u8> {
        let channels = 14_usize;
        let sample_bytes = usize::from(bits / 8);
        let frames = 8_usize;
        let fmt_len = if extensible { 40_usize } else { 16_usize };
        let data_size = frames * channels * sample_bytes;
        let riff_size = 4 + 8 + fmt_len + 8 + data_size;
        let mut bytes = Vec::with_capacity(8 + riff_size);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(riff_size as u32).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&(fmt_len as u32).to_le_bytes());
        bytes.extend_from_slice(&(if extensible { 0xfffe_u16 } else { tag }).to_le_bytes());
        bytes.extend_from_slice(&(channels as u16).to_le_bytes());
        bytes.extend_from_slice(&48_000_u32.to_le_bytes());
        bytes.extend_from_slice(&(48_000 * channels as u32 * sample_bytes as u32).to_le_bytes());
        bytes.extend_from_slice(&((channels * sample_bytes) as u16).to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        if extensible {
            bytes.extend_from_slice(&22_u16.to_le_bytes());
            bytes.extend_from_slice(&bits.to_le_bytes());
            bytes.extend_from_slice(&0_u32.to_le_bytes());
            let guid = if tag == 1 {
                [1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]
            } else {
                [3, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]
            };
            bytes.extend_from_slice(&guid);
        }
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(data_size as u32).to_le_bytes());
        for frame in 0..frames {
            for channel in 0..channels {
                let value = if frame == 2 && channel == 0 {
                    sample_value
                } else {
                    0.0
                };
                match (tag, bits) {
                    (1, 16) => bytes.extend_from_slice(&((value * 32_767.) as i16).to_le_bytes()),
                    (1, 24) => {
                        let sample = (value * 8_388_607.) as i32;
                        bytes.extend_from_slice(&sample.to_le_bytes()[..3]);
                    }
                    (3, 32) => bytes.extend_from_slice(&value.to_le_bytes()),
                    _ => unreachable!(),
                }
            }
        }
        bytes
    }

    #[test]
    fn decodes_signed_pcm16_and_pcm24() {
        for bits in [16, 24] {
            let emitters = read(&make_wav(1, bits, false, 1.0)).expect("valid PCM BRIR");
            assert_eq!(emitters.len(), 1);
            let impulse = emitters[0].ir[0][2];
            let expected = if bits == 16 {
                32_767. / 32_768.
            } else {
                8_388_607. / 8_388_608.
            };
            assert!(
                (impulse - expected).abs() < 2e-6,
                "bits={bits} impulse={impulse}"
            );
        }
    }

    #[test]
    fn accepts_extensible_pcm_and_float32_and_enforces_header_and_magnitude_bounds() {
        let ext_pcm = make_wav(1, 24, true, 1.0);
        assert!(is_multichannel_wav(&ext_pcm));
        assert_eq!(read(&ext_pcm).unwrap().len(), 1);

        let ext_float = make_wav(3, 32, true, 0.5);
        assert!(is_multichannel_wav(&ext_float));
        let emitters = read(&ext_float).unwrap();
        assert!((emitters[0].ir[0][2] - 0.5).abs() < 1e-6);

        // Extreme float magnitude >= 1e6 rejected by BRIR domain policy
        let huge_float = make_wav(3, 32, false, 1.0e6);
        assert!(is_multichannel_wav(&huge_float));
        assert!(read(&huge_float).is_err());

        // Mismatched RIFF size, bad block_align, bad byte_rate
        let mut bad_riff = ext_float.clone();
        bad_riff[4..8].copy_from_slice(&12_u32.to_le_bytes());
        assert!(!is_multichannel_wav(&bad_riff));
        assert!(read(&bad_riff).is_err());

        let mut bad_align = ext_float.clone();
        bad_align[32..34].copy_from_slice(&4_u16.to_le_bytes());
        assert!(!is_multichannel_wav(&bad_align));
        assert!(read(&bad_align).is_err());

        let mut bad_rate = ext_float;
        bad_rate[28..32].copy_from_slice(&1_000_u32.to_le_bytes());
        assert!(!is_multichannel_wav(&bad_rate));
        assert!(read(&bad_rate).is_err());
    }
}
