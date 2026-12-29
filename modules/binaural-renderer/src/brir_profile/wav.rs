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
    let frame_bytes = usize::from(word(2)) * 4;
    let rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap());
    let byte_rate = u32::from_le_bytes(fmt[8..12].try_into().unwrap());
    if !matches!(word(2), 14 | 16)
        || !(8000..=192000).contains(&rate)
        || byte_rate != rate * frame_bytes as u32
        || usize::from(word(12)) != frame_bytes
        || word(14) != 32
        || data.is_empty()
        || !data.len().is_multiple_of(frame_bytes)
    {
        return Err(invalid(
            "Expected complete 14/16-channel, 32-bit BRIR frames at 8–192 kHz",
        ));
    }
    if fmt.len() != 16 && (fmt.len() < 18 || usize::from(word(16)) != fmt.len() - 18) {
        return Err(invalid("Invalid BRIR fmt extension"));
    }
    if tag == 0xfffe {
        if fmt.len() < 40
            || word(18) != 32
            || fmt[26..40] != [0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]
        {
            return Err(invalid("Invalid WAVEFORMATEXTENSIBLE BRIR subtype"));
        }
        tag = word(24);
    }
    if !matches!(tag, 1 | 3) {
        return Err(invalid("Expected signed PCM32 or float32 BRIR samples"));
    }
    Ok(Wave {
        data,
        rate,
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
        frame_bytes,
        float,
    } = parse(bytes)?;
    let frames = data.len() / frame_bytes;
    let output = (frames * SAMPLE_RATE_HZ as usize).div_ceil(rate as usize);
    if output > MAX_VALUES / 14 {
        return Err(invalid("Resampled BRIR exceeds the decoded size limit"));
    }
    let channels = frame_bytes / 4;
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
                let offset = 4 * track;
                let sample = frame[offset..offset + 4].try_into().unwrap();
                *x = if float {
                    f32::from_le_bytes(sample)
                } else {
                    i32::from_le_bytes(sample) as f32 / 2_147_483_648.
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
