//! Shared zero-copy RIFF/WAVE container parser and PCM/float32 sample decoder.
//!
//! Container and `fmt ` metadata invariants are enforced once here, while
//! caller-specific domain bounds (channel counts, sample rate range, frame
//! count bounds, and float sample magnitude policy) are supplied via
//! [`WavePolicy`].

use std::fmt;
use std::ops::RangeInclusive;

const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleFormat {
    Pcm16,
    Pcm24,
    Pcm32,
    Float32,
}

impl SampleFormat {
    #[inline]
    pub const fn sample_bytes(self) -> usize {
        match self {
            Self::Pcm16 => 2,
            Self::Pcm24 => 3,
            Self::Pcm32 | Self::Float32 => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FloatValidation {
    FiniteOnly,
    MaxAbs(f32),
}

impl FloatValidation {
    #[inline]
    pub fn is_valid(self, value: f32) -> bool {
        match self {
            Self::FiniteOnly => value.is_finite(),
            Self::MaxAbs(limit) => value.is_finite() && value.abs() < limit,
        }
    }
}

#[derive(Clone, Debug)]
pub struct WavePolicy<'a> {
    pub max_bytes: usize,
    pub allowed_channels: &'a [u16],
    pub sample_rate_range: RangeInclusive<u32>,
    pub frame_count_range: RangeInclusive<usize>,
    pub float_validation: FloatValidation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaveError {
    InvalidContainer(&'static str),
    InvalidFormat(&'static str),
    UnsupportedFormat(&'static str),
    UnsupportedChannelCount(u16),
    UnsupportedSampleRate(u32),
    UnsupportedFrameCount(usize),
    NonFiniteSample,
    InvalidSample(&'static str),
    ChannelOutOfRange,
    BufferLengthMismatch,
}

impl fmt::Display for WaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidContainer(msg)
            | Self::InvalidFormat(msg)
            | Self::UnsupportedFormat(msg)
            | Self::InvalidSample(msg) => f.write_str(msg),
            Self::UnsupportedChannelCount(channels) => {
                write!(f, "Unsupported WAV channel count: {channels}")
            }
            Self::UnsupportedSampleRate(sample_rate) => {
                write!(f, "Unsupported WAV sample rate: {sample_rate} Hz")
            }
            Self::UnsupportedFrameCount(frames) => {
                write!(f, "WAV frame count {frames} out of range")
            }
            Self::NonFiniteSample => f.write_str("Non-finite floating-point WAV sample"),
            Self::ChannelOutOfRange => f.write_str("WAV channel index out of range"),
            Self::BufferLengthMismatch => f.write_str("WAV output buffer length mismatch"),
        }
    }
}

impl std::error::Error for WaveError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParsedWave<'a> {
    data: &'a [u8],
    sample_rate: u32,
    channels: u16,
    sample_format: SampleFormat,
    frame_bytes: usize,
    frames: usize,
}

impl<'a> ParsedWave<'a> {
    #[inline]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    #[inline]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    #[inline]
    pub const fn sample_format(&self) -> SampleFormat {
        self.sample_format
    }

    #[inline]
    pub const fn frames(&self) -> usize {
        self.frames
    }

    #[inline]
    pub const fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Validate all samples without allocating. Integer PCM samples are always
    /// finite in `[-1.0, 1.0]`; IEEE float32 samples are checked against `mode`.
    pub fn validate_samples(&self, mode: FloatValidation) -> Result<(), WaveError> {
        if self.sample_format == SampleFormat::Float32 {
            for &sample in self.data.as_chunks::<4>().0 {
                let value = f32::from_le_bytes(sample);
                if !value.is_finite() {
                    return Err(WaveError::NonFiniteSample);
                }
                if !mode.is_valid(value) {
                    return Err(WaveError::InvalidSample(
                        "Invalid floating-point WAV sample",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Decode a single interleaved channel into `out` (whose length must equal
    /// `self.frames()`). Callers validating float bounds should call
    /// [`Self::validate_samples`] beforehand.
    pub fn decode_channel(&self, channel: usize, out: &mut [f32]) -> Result<(), WaveError> {
        if channel >= usize::from(self.channels) {
            return Err(WaveError::ChannelOutOfRange);
        }
        if out.len() != self.frames {
            return Err(WaveError::BufferLengthMismatch);
        }
        let sample_bytes = self.sample_format.sample_bytes();
        let offset = sample_bytes * channel;
        for (dst, frame) in out.iter_mut().zip(self.data.chunks_exact(self.frame_bytes)) {
            *dst = decode_sample(self.sample_format, &frame[offset..offset + sample_bytes]);
        }
        Ok(())
    }

    /// Validate all samples against `mode` and decode every channel into planar
    /// `Vec<f32>` buffers.
    pub fn decode_planar(&self, mode: FloatValidation) -> Result<Vec<Vec<f32>>, WaveError> {
        self.validate_samples(mode)?;
        let channels = usize::from(self.channels);
        let sample_bytes = self.sample_format.sample_bytes();
        let mut out = vec![Vec::with_capacity(self.frames); channels];
        for frame in self.data.chunks_exact(self.frame_bytes) {
            for (ch, channel_buf) in out.iter_mut().enumerate() {
                let start = ch * sample_bytes;
                let sample = &frame[start..start + sample_bytes];
                channel_buf.push(decode_sample(self.sample_format, sample));
            }
        }
        Ok(out)
    }
}

#[inline]
fn decode_sample(format: SampleFormat, sample: &[u8]) -> f32 {
    match format {
        SampleFormat::Pcm16 => i16::from_le_bytes(sample.try_into().unwrap()) as f32 / 32_768.,
        SampleFormat::Pcm24 => {
            let raw = i32::from_le_bytes([
                sample[0],
                sample[1],
                sample[2],
                if sample[2] & 0x80 != 0 { 0xff } else { 0 },
            ]);
            raw as f32 / 8_388_608.
        }
        SampleFormat::Pcm32 => {
            i32::from_le_bytes(sample.try_into().unwrap()) as f32 / 2_147_483_648.
        }
        SampleFormat::Float32 => f32::from_le_bytes(sample.try_into().unwrap()),
    }
}

/// Parse and validate a RIFF/WAVE byte slice into a zero-copy [`ParsedWave`]
/// view without allocating.
pub fn parse_riff_wave<'a>(
    bytes: &'a [u8],
    policy: &WavePolicy<'_>,
) -> Result<ParsedWave<'a>, WaveError> {
    if bytes.len() < 12
        || bytes.len() > policy.max_bytes
        || &bytes[..4] != b"RIFF"
        || &bytes[8..12] != b"WAVE"
    {
        return Err(WaveError::InvalidContainer(
            "Expected a size-bounded RIFF WAVE file",
        ));
    }
    let riff_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    if riff_size != bytes.len() - 8 {
        return Err(WaveError::InvalidContainer("Invalid RIFF size"));
    }

    let mut chunks = &bytes[12..];
    let mut fmt: Option<&'a [u8]> = None;
    let mut data: Option<&'a [u8]> = None;
    while !chunks.is_empty() {
        let Some((header, rest)) = chunks.split_at_checked(8) else {
            return Err(WaveError::InvalidContainer("Truncated WAV chunk header"));
        };
        let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        let padded = len
            .checked_add(len & 1)
            .ok_or(WaveError::InvalidContainer("WAV chunk size overflow"))?;
        if padded > rest.len() {
            return Err(WaveError::InvalidContainer(
                "Truncated WAV chunk or missing pad byte",
            ));
        }
        match &header[..4] {
            b"fmt " if fmt.is_some() => {
                return Err(WaveError::InvalidContainer("Duplicate WAV fmt chunk"));
            }
            b"data" if data.is_some() => {
                return Err(WaveError::InvalidContainer("Duplicate WAV data chunk"));
            }
            b"fmt " => fmt = Some(&rest[..len]),
            b"data" => data = Some(&rest[..len]),
            _ => {}
        }
        chunks = &rest[padded..];
    }

    let fmt = fmt
        .filter(|chunk| chunk.len() >= 16)
        .ok_or(WaveError::InvalidContainer(
            "Missing or truncated WAV fmt chunk",
        ))?;
    let data = data.ok_or(WaveError::InvalidContainer("Missing WAV data chunk"))?;

    let word = |i: usize| u16::from_le_bytes([fmt[i], fmt[i + 1]]);
    let mut tag = word(0);
    let channels = word(2);
    let sample_rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap());
    let byte_rate = u32::from_le_bytes(fmt[8..12].try_into().unwrap());
    let block_align = word(12);
    let bits = word(14);

    if fmt.len() > 16 && (fmt.len() < 18 || usize::from(word(16)) != fmt.len() - 18) {
        return Err(WaveError::InvalidFormat("Invalid WAV fmt extension size"));
    }

    let valid_bits = if tag == 0xfffe {
        if fmt.len() < 40 {
            return Err(WaveError::InvalidFormat(
                "Truncated WAVEFORMATEXTENSIBLE fmt chunk",
            ));
        }
        let valid = word(18);
        let subformat = &fmt[24..40];
        tag = if subformat == KSDATAFORMAT_SUBTYPE_PCM {
            1
        } else if subformat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
            3
        } else {
            return Err(WaveError::UnsupportedFormat(
                "Unsupported WAVEFORMATEXTENSIBLE subtype",
            ));
        };
        valid
    } else {
        bits
    };

    if valid_bits == 0 || valid_bits > bits {
        return Err(WaveError::InvalidFormat(
            "Invalid WAV valid_bits_per_sample",
        ));
    }

    let sample_format = match (tag, bits) {
        (1, 16) => SampleFormat::Pcm16,
        (1, 24) => SampleFormat::Pcm24,
        (1, 32) => SampleFormat::Pcm32,
        (3, 32) => SampleFormat::Float32,
        _ => {
            return Err(WaveError::UnsupportedFormat(
                "Expected signed 16/24/32-bit PCM or 32-bit float WAV samples",
            ));
        }
    };

    if channels == 0 || !policy.allowed_channels.contains(&channels) {
        return Err(WaveError::UnsupportedChannelCount(channels));
    }
    if !policy.sample_rate_range.contains(&sample_rate) {
        return Err(WaveError::UnsupportedSampleRate(sample_rate));
    }

    let sample_bytes = sample_format.sample_bytes();
    let frame_bytes = usize::from(channels)
        .checked_mul(sample_bytes)
        .ok_or(WaveError::InvalidFormat("WAV frame size overflow"))?;
    let expected_byte_rate = u32::try_from(frame_bytes)
        .ok()
        .and_then(|fb| sample_rate.checked_mul(fb))
        .ok_or(WaveError::InvalidFormat("WAV byte_rate overflow"))?;

    if usize::from(block_align) != frame_bytes || byte_rate != expected_byte_rate {
        return Err(WaveError::InvalidFormat(
            "Inconsistent WAV block_align or byte_rate",
        ));
    }
    if !data.len().is_multiple_of(frame_bytes) {
        return Err(WaveError::InvalidContainer("Incomplete WAV data frame"));
    }

    let frames = data.len() / frame_bytes;
    if !policy.frame_count_range.contains(&frames) {
        return Err(WaveError::UnsupportedFrameCount(frames));
    }

    Ok(ParsedWave {
        data,
        sample_rate,
        channels,
        sample_format,
        frame_bytes,
        frames,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_wav(
        tag: u16,
        bits: u16,
        channels: u16,
        sample_rate: u32,
        samples: &[u8],
        extensible: bool,
    ) -> Vec<u8> {
        let fmt_len = if extensible { 40_u32 } else { 16_u32 };
        let sample_bytes = u32::from(bits / 8);
        let block_align = channels * (bits / 8);
        let byte_rate = sample_rate * u32::from(channels) * sample_bytes;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&fmt_len.to_le_bytes());
        bytes.extend_from_slice(&(if extensible { 0xfffe_u16 } else { tag }).to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
        bytes.extend_from_slice(&block_align.to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        if extensible {
            bytes.extend_from_slice(&22_u16.to_le_bytes());
            bytes.extend_from_slice(&bits.to_le_bytes());
            bytes.extend_from_slice(&0_u32.to_le_bytes());
            let guid = if tag == 1 {
                KSDATAFORMAT_SUBTYPE_PCM
            } else {
                KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
            };
            bytes.extend_from_slice(&guid);
        }
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(samples.len() as u32).to_le_bytes());
        bytes.extend_from_slice(samples);
        if samples.len() & 1 != 0 {
            bytes.push(0);
        }
        let riff_size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
        bytes
    }

    fn stereo_policy(float_validation: FloatValidation) -> WavePolicy<'static> {
        WavePolicy {
            max_bytes: 1024 * 1024,
            allowed_channels: &[1, 2],
            sample_rate_range: 48_000..=48_000,
            frame_count_range: 1..=65_536,
            float_validation,
        }
    }

    #[test]
    fn parses_and_decodes_pcm16_pcm24_pcm32_and_float32_including_extensible() {
        let policy = stereo_policy(FloatValidation::FiniteOnly);

        let pcm16 = build_wav(1, 16, 1, 48_000, &i16::MAX.to_le_bytes(), false);
        let parsed = parse_riff_wave(&pcm16, &policy).unwrap();
        let planar = parsed.decode_planar(policy.float_validation).unwrap();
        assert!((planar[0][0] - 32_767. / 32_768.).abs() < 1e-7);

        let neg_24 = (-8_388_608_i32).to_le_bytes();
        let pcm24 = build_wav(1, 24, 1, 48_000, &neg_24[..3], true);
        let parsed = parse_riff_wave(&pcm24, &policy).unwrap();
        assert_eq!(parsed.sample_format(), SampleFormat::Pcm24);
        let mut buf = [0.0_f32; 1];
        parsed.decode_channel(0, &mut buf).unwrap();
        assert_eq!(buf[0], -1.0);

        let pcm32 = build_wav(1, 32, 1, 48_000, &i32::MIN.to_le_bytes(), true);
        let parsed = parse_riff_wave(&pcm32, &policy).unwrap();
        let planar = parsed.decode_planar(policy.float_validation).unwrap();
        assert_eq!(planar[0][0], -1.0);

        let float32 = build_wav(3, 32, 1, 48_000, &0.5_f32.to_le_bytes(), true);
        let parsed = parse_riff_wave(&float32, &policy).unwrap();
        let planar = parsed.decode_planar(policy.float_validation).unwrap();
        assert_eq!(planar[0][0], 0.5);
    }

    #[test]
    fn enforces_container_and_fmt_invariants() {
        let policy = stereo_policy(FloatValidation::FiniteOnly);
        let base = build_wav(1, 16, 1, 48_000, &[0, 0, 1, 0], false);
        assert!(parse_riff_wave(&base, &policy).is_ok());

        // Mismatched RIFF size
        let mut bad_riff = base.clone();
        let wrong_size = ((bad_riff.len() - 8) as u32) + 4;
        bad_riff[4..8].copy_from_slice(&wrong_size.to_le_bytes());
        assert!(parse_riff_wave(&bad_riff, &policy).is_err());

        // Trailing bytes after last chunk
        let mut trailing = base.clone();
        trailing.extend_from_slice(&[0, 0]);
        let size = (trailing.len() - 8) as u32;
        trailing[4..8].copy_from_slice(&size.to_le_bytes());
        assert!(parse_riff_wave(&trailing, &policy).is_err());

        // Odd chunk missing pad byte
        let mut missing_pad = base.clone();
        missing_pad.extend_from_slice(b"JUNK\x01\x00\x00\x00x");
        let size = (missing_pad.len() - 8) as u32;
        missing_pad[4..8].copy_from_slice(&size.to_le_bytes());
        assert!(parse_riff_wave(&missing_pad, &policy).is_err());

        // Duplicate fmt chunk
        let mut dup_fmt = base.clone();
        dup_fmt.extend_from_slice(&base[12..36]);
        let size = (dup_fmt.len() - 8) as u32;
        dup_fmt[4..8].copy_from_slice(&size.to_le_bytes());
        assert!(parse_riff_wave(&dup_fmt, &policy).is_err());

        // Duplicate data chunk
        let mut dup_data = base.clone();
        dup_data.extend_from_slice(b"data\x04\x00\x00\x00\x00\x00\x00\x00");
        let size = (dup_data.len() - 8) as u32;
        dup_data[4..8].copy_from_slice(&size.to_le_bytes());
        assert!(parse_riff_wave(&dup_data, &policy).is_err());

        // Bad block_align
        let mut bad_align = base.clone();
        bad_align[32..34].copy_from_slice(&4_u16.to_le_bytes());
        assert!(parse_riff_wave(&bad_align, &policy).is_err());

        // Bad byte_rate
        let mut bad_rate = base.clone();
        bad_rate[28..32].copy_from_slice(&1234_u32.to_le_bytes());
        assert!(parse_riff_wave(&bad_rate, &policy).is_err());

        // Bad cbSize in extensible header
        let mut bad_cb = build_wav(1, 16, 1, 48_000, &[0, 0, 1, 0], true);
        bad_cb[36..38].copy_from_slice(&20_u16.to_le_bytes());
        assert!(parse_riff_wave(&bad_cb, &policy).is_err());

        // valid_bits out of bounds (0 and > bits)
        let mut zero_valid = build_wav(1, 24, 1, 48_000, &[0, 0, 0], true);
        zero_valid[38..40].copy_from_slice(&0_u16.to_le_bytes());
        assert!(parse_riff_wave(&zero_valid, &policy).is_err());

        let mut high_valid = build_wav(1, 24, 1, 48_000, &[0, 0, 0], true);
        high_valid[38..40].copy_from_slice(&32_u16.to_le_bytes());
        assert!(parse_riff_wave(&high_valid, &policy).is_err());

        // Bounded input size
        let tiny_policy = WavePolicy {
            max_bytes: 16,
            ..policy
        };
        assert!(parse_riff_wave(&base, &tiny_policy).is_err());
    }

    #[test]
    fn enforces_float_validation_modes() {
        let big = build_wav(3, 32, 1, 48_000, &1.0e6_f32.to_le_bytes(), false);
        let finite_policy = stereo_policy(FloatValidation::FiniteOnly);
        let parsed = parse_riff_wave(&big, &finite_policy).unwrap();
        assert!(parsed.validate_samples(FloatValidation::FiniteOnly).is_ok());
        assert!(
            parsed
                .validate_samples(FloatValidation::MaxAbs(1e6))
                .is_err()
        );

        let inf = build_wav(3, 32, 1, 48_000, &f32::INFINITY.to_le_bytes(), false);
        let parsed_inf = parse_riff_wave(&inf, &finite_policy).unwrap();
        assert_eq!(
            parsed_inf.validate_samples(FloatValidation::FiniteOnly),
            Err(WaveError::NonFiniteSample)
        );
        assert_eq!(
            parsed_inf.validate_samples(FloatValidation::MaxAbs(1e6)),
            Err(WaveError::NonFiniteSample)
        );
        assert!(matches!(
            parsed.validate_samples(FloatValidation::MaxAbs(1e6)),
            Err(WaveError::InvalidSample(_))
        ));
    }

    #[test]
    fn reports_structured_wave_error_variants() {
        let policy = stereo_policy(FloatValidation::FiniteOnly);

        // Unsupported channel count
        let four_ch = build_wav(1, 16, 4, 48_000, &[0; 8], false);
        assert_eq!(
            parse_riff_wave(&four_ch, &policy),
            Err(WaveError::UnsupportedChannelCount(4))
        );

        // Unsupported sample rate
        let wrong_sr = build_wav(1, 16, 1, 44_100, &[0; 4], false);
        assert_eq!(
            parse_riff_wave(&wrong_sr, &policy),
            Err(WaveError::UnsupportedSampleRate(44_100))
        );

        // Unsupported frame count (empty data vs over-length)
        let empty = build_wav(1, 16, 1, 48_000, &[], false);
        assert_eq!(
            parse_riff_wave(&empty, &policy),
            Err(WaveError::UnsupportedFrameCount(0))
        );
        let short_policy = WavePolicy {
            frame_count_range: 1..=1,
            ..policy.clone()
        };
        let two_frames = build_wav(1, 16, 1, 48_000, &[0; 4], false);
        assert_eq!(
            parse_riff_wave(&two_frames, &short_policy),
            Err(WaveError::UnsupportedFrameCount(2))
        );

        // Unsupported format tag / bits
        let bad_bits = build_wav(1, 8, 1, 48_000, &[0, 0], false);
        assert!(matches!(
            parse_riff_wave(&bad_bits, &policy),
            Err(WaveError::UnsupportedFormat(_))
        ));

        // Unsupported WAVEFORMATEXTENSIBLE subtype
        let mut bad_subformat = build_wav(1, 16, 1, 48_000, &[0, 0], true);
        bad_subformat[44] = 0x99;
        assert!(matches!(
            parse_riff_wave(&bad_subformat, &policy),
            Err(WaveError::UnsupportedFormat(_))
        ));

        // Structural fmt corruption stays InvalidFormat
        let mut bad_cb = build_wav(1, 16, 1, 48_000, &[0, 0], true);
        bad_cb[36..38].copy_from_slice(&20_u16.to_le_bytes());
        assert!(matches!(
            parse_riff_wave(&bad_cb, &policy),
            Err(WaveError::InvalidFormat(_))
        ));
    }
}
