//! Impulcifer hrir.wav and hesuvi.wav have different, fixed track orders.
//! Both encode ear *pairs* per source, not WAVE speaker-mask positions.

use super::{BrirEmitter, MAX_VALUES, Result, invalid};
use crate::{SAMPLE_RATE_HZ, cartesian, sofa};

// Speaker order in the prepared set: FL FR FC BL BR SL SR. Impulcifer
// models the back pair at ±150°. Its 16-channel export reserves 6,7 for
// LFE. Missing speakers are written as two zero tracks. HeSuVi reverses
// the right-hand speakers' ear order and splits the centre across tracks.
const AZIMUTH: [f64; 7] = [30., -30., 0., 150., -150., 90., -90.];
const IMPULCIFER: [[usize; 2]; 7] = [[0, 1], [2, 3], [4, 5], [8, 9], [10, 11], [12, 13], [14, 15]];
const HESUVI: [[usize; 2]; 7] = [[0, 1], [8, 7], [6, 13], [4, 5], [12, 11], [2, 3], [10, 9]];

struct Wave<'a> {
    data: &'a [u8],
    rate: u32,
    sample_bytes: usize,
    frame_bytes: usize,
    float: bool,
}

fn parse(bytes: &[u8]) -> Result<Wave<'_>> {
    if bytes.len() < 12
        || bytes.len() as u64 > crate::profile_file::MAX_PROFILE_BYTES
        || &bytes[..4] != b"RIFF"
        || &bytes[8..12] != b"WAVE"
        || u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize != bytes.len() - 8
    {
        return Err(invalid("Expected a size-bounded RIFF WAVE file"));
    }
    let mut chunks = &bytes[12..];
    let mut fmt = None;
    let mut data = None;
    while !chunks.is_empty() {
        let Some((header, rest)) = chunks.split_at_checked(8) else {
            return Err(invalid("Truncated BRIR chunk header"));
        };
        let n = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
        if n > rest.len() || (n % 2 == 1 && n == rest.len()) {
            return Err(invalid("Truncated BRIR chunk or missing pad byte"));
        }
        match &header[..4] {
            b"fmt " if fmt.is_some() => return Err(invalid("Duplicate BRIR fmt chunk")),
            b"data" if data.is_some() => return Err(invalid("Duplicate BRIR data chunk")),
            b"fmt " => fmt = Some(&rest[..n]),
            b"data" => data = Some(&rest[..n]),
            _ => (),
        }
        chunks = &rest[n + (n & 1)..];
    }
    let fmt = fmt
        .filter(|chunk| chunk.len() >= 16)
        .ok_or_else(|| invalid("Missing or truncated BRIR format"))?;
    let data = data.ok_or_else(|| invalid("Missing BRIR samples"))?;
    let word = |i: usize| u16::from_le_bytes([fmt[i], fmt[i + 1]]);
    let mut tag = word(0);
    let channels = usize::from(word(2));
    let rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap());
    let byte_rate = u32::from_le_bytes(fmt[8..12].try_into().unwrap());
    let bits = usize::from(word(14));
    let sample_bytes = bits.div_ceil(8);
    let frame_bytes = channels.saturating_mul(sample_bytes);
    if !matches!(channels, 14 | 16)
        || !matches!(bits, 16 | 24 | 32)
        || !(8000..=192000).contains(&rate)
        || byte_rate != rate.saturating_mul(frame_bytes as u32)
        || usize::from(word(12)) != frame_bytes
        || data.is_empty()
        || !data.len().is_multiple_of(frame_bytes)
    {
        return Err(invalid(
            "Expected complete 14/16-channel, 16/24/32-bit BRIR frames at 8–192 kHz",
        ));
    }
    if fmt.len() != 16 && (fmt.len() < 18 || usize::from(word(16)) != fmt.len() - 18) {
        return Err(invalid("Invalid BRIR fmt extension"));
    }
    if tag == 0xfffe {
        if fmt.len() < 40
            || usize::from(word(18)) != bits
            || fmt[26..40] != [0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]
        {
            return Err(invalid("Invalid WAVEFORMATEXTENSIBLE BRIR subtype"));
        }
        tag = word(24);
    }
    if tag == 3 && bits != 32 {
        return Err(invalid("Expected float32 BRIR samples"));
    }
    if !matches!(tag, 1 | 3) {
        return Err(invalid("Expected signed PCM or float32 BRIR samples"));
    }
    Ok(Wave {
        data,
        rate,
        sample_bytes,
        frame_bytes,
        float: tag == 3,
    })
}

/// Distinguish directional BRIRs from Croksor's legacy four-channel matrix
/// before decoding or allocating any sample arrays. Parsing still validates
/// the file and each sample when creating the prepared set.
pub fn is_multichannel_wav(bytes: &[u8]) -> bool {
    parse(bytes).is_ok()
}

pub(super) fn read(bytes: &[u8]) -> Result<Vec<BrirEmitter>> {
    let Wave {
        data,
        rate,
        sample_bytes,
        frame_bytes,
        float,
    } = parse(bytes)?;
    let frames = data.len() / frame_bytes;
    let output = (frames * SAMPLE_RATE_HZ as usize).div_ceil(rate as usize);
    if output > MAX_VALUES / 14 {
        return Err(invalid("Resampled BRIR exceeds the decoded size limit"));
    }
    let channels = frame_bytes / sample_bytes;
    let order = if channels == 16 { IMPULCIFER } else { HESUVI };
    // Check every floating-point value, including the ignored LFE. Invalid
    // data must not become acceptable simply because a channel is muted.
    if float
        && data.chunks_exact(4).any(|b| {
            let x = f32::from_le_bytes(b.try_into().unwrap());
            !x.is_finite() || x.abs() >= 1e6
        })
    {
        return Err(invalid("Invalid floating-point BRIR sample"));
    }
    let mut emitters = Vec::new();
    let mut input = vec![0.; frames];
    let mut converter = sofa::RoomResampler::default();
    for (emitter, tracks) in order.into_iter().enumerate() {
        let mut ir = [Vec::new(), Vec::new()];
        let mut present = false;
        for (dest, track) in ir.iter_mut().zip(tracks) {
            for (x, frame) in input.iter_mut().zip(data.chunks_exact(frame_bytes)) {
                let offset = sample_bytes * track;
                let sample = &frame[offset..offset + sample_bytes];
                *x = if float {
                    f32::from_le_bytes(sample.try_into().unwrap())
                } else {
                    match sample_bytes {
                        2 => i16::from_le_bytes(sample.try_into().unwrap()) as f32 / 32_768.,
                        3 => {
                            let raw = i32::from(sample[0])
                                | (i32::from(sample[1]) << 8)
                                | (i32::from(sample[2]) << 16);
                            let signed = if raw & 0x0080_0000 != 0 {
                                raw | !0x00ff_ffff
                            } else {
                                raw
                            };
                            signed as f32 / 8_388_608.
                        }
                        4 => i32::from_le_bytes(sample.try_into().unwrap()) as f32 / 2_147_483_648.,
                        _ => unreachable!("validated PCM sample width"),
                    }
                };
            }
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
    use super::read;

    fn pcm_wav(bits: u16) -> Vec<u8> {
        let channels = 14_usize;
        let sample_bytes = usize::from(bits / 8);
        let frames = 8_usize;
        let data_size = frames * channels * sample_bytes;
        let riff_size = 4 + 8 + 16 + 8 + data_size;
        let mut bytes = Vec::with_capacity(8 + riff_size);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(riff_size as u32).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&(channels as u16).to_le_bytes());
        bytes.extend_from_slice(&48_000_u32.to_le_bytes());
        bytes.extend_from_slice(&(48_000 * channels as u32 * sample_bytes as u32).to_le_bytes());
        bytes.extend_from_slice(&((channels * sample_bytes) as u16).to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(data_size as u32).to_le_bytes());
        for frame in 0..frames {
            for channel in 0..channels {
                let value = if frame == 2 && channel == 0 { 1.0 } else { 0.0 };
                match bits {
                    16 => bytes.extend_from_slice(&((value * 32_767.) as i16).to_le_bytes()),
                    24 => {
                        let sample = (value * 8_388_607.) as i32;
                        bytes.extend_from_slice(&sample.to_le_bytes()[..3]);
                    }
                    _ => unreachable!(),
                }
            }
        }
        bytes
    }

    #[test]
    fn decodes_signed_pcm16_and_pcm24() {
        for bits in [16, 24] {
            let emitters = read(&pcm_wav(bits)).expect("valid PCM BRIR");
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
}
