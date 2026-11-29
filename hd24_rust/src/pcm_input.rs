//! Container-independent PCM input used by PC-to-HD24 transfers.
//!
//! Both WAV and AIFF inputs are decoded to signed 24-bit samples with the
//! file's original rate, channel count and sample width preserved for warning
//! generation. No resampling happens here.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use crate::aiff::{AiffError, read_pcm_aiff};
use crate::pcm::{PcmError, decode_sample, sample_bytes};
use crate::wav::{WavError, read_pcm_wav};

/// Bits per sample used by HD24 audio and preferred for import sources.
pub const PREFERRED_BITS_PER_SAMPLE: u16 = 24;

/// Encoding of an imported audio file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    /// Integer PCM samples.
    Pcm,
    /// 32-bit IEEE floating-point samples.
    Float,
}

impl fmt::Display for SampleFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pcm => write!(f, "PCM"),
            Self::Float => write!(f, "float"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InputSample {
    I16(i16),
    I24(i32),
    I32(i32),
    F32(f32),
}

pub fn input_sample_to_i24(sample: InputSample) -> i32 {
    const MIN: i32 = -8_388_607;
    const MAX: i32 = 8_388_607;
    let value = match sample {
        InputSample::I16(value) => i32::from(value) << 8,
        InputSample::I24(value) => value,
        InputSample::I32(value) => value >> 8,
        InputSample::F32(value) => {
            if value.is_nan() {
                return 0;
            }
            (value.clamp(-1.0, 1.0) * MAX as f32).round() as i32
        }
    };
    value.clamp(MIN, MAX)
}

/// Decoded samples from a WAV or AIFF input file.
///
/// `samples` are interleaved by channel and normalized to signed 24-bit
/// values, matching the format written to an HD24 track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmInput {
    /// Interleaved channel count.
    pub channels: u16,
    /// Sample rate stored in the source file.
    pub sample_rate: u32,
    /// Sample width stored in the source file.
    pub bits_per_sample: u16,
    /// PCM or IEEE-float encoding from the source file.
    pub format: SampleFormat,
    /// Interleaved samples normalized to signed 24-bit.
    pub samples: Vec<i32>,
}

impl PcmInput {
    /// Number of interleaved sample frames in the input.
    pub fn frames(&self) -> usize {
        if self.channels == 0 {
            return 0;
        }
        self.samples.len() / usize::from(self.channels)
    }
}

/// Errors while opening or decoding an audio input file.
#[derive(Debug)]
pub enum InputError {
    /// The source file could not be read.
    Io(io::Error),
    /// The file is neither RIFF/WAVE nor FORM/AIFF or FORM/AIFC.
    UnknownContainer,
    /// The WAV file is malformed or uses unsupported parameters.
    Wav(WavError),
    /// The AIFF or AIFC file is malformed or uses unsupported parameters.
    Aiff(AiffError),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "audio input I/O error: {error}"),
            Self::UnknownContainer => write!(f, "unsupported audio input container"),
            Self::Wav(error) => write!(f, "{error}"),
            Self::Aiff(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for InputError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Wav(error) => Some(error),
            Self::Aiff(error) => Some(error),
            Self::UnknownContainer => None,
        }
    }
}

impl From<io::Error> for InputError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<WavError> for InputError {
    fn from(value: WavError) -> Self {
        Self::Wav(value)
    }
}

impl From<AiffError> for InputError {
    fn from(value: AiffError) -> Self {
        Self::Aiff(value)
    }
}

/// Read WAV or AIFF audio from memory, selecting the reader from the header.
pub fn read_pcm_input(data: &[u8]) -> Result<PcmInput, InputError> {
    if data.len() < 12 {
        return Err(InputError::UnknownContainer);
    }
    if &data[0..4] == b"RIFF" && &data[8..12] == b"WAVE" {
        return Ok(read_pcm_wav(data)?);
    }
    if &data[0..4] == b"FORM" && (&data[8..12] == b"AIFF" || &data[8..12] == b"AIFC") {
        return Ok(read_pcm_aiff(data)?);
    }
    Err(InputError::UnknownContainer)
}

/// Read WAV or AIFF audio from `path`, selecting the reader from the content.
pub fn read_pcm_input_file(path: impl AsRef<Path>) -> Result<PcmInput, InputError> {
    let bytes = fs::read(path)?;
    read_pcm_input(&bytes)
}

pub(crate) fn decode_samples(
    payload: &[u8],
    bits: u16,
    little_endian: bool,
) -> Result<Vec<i32>, PcmError> {
    let width = sample_bytes(bits).ok_or(PcmError::UnsupportedBits(bits))?;
    if !payload.len().is_multiple_of(width) {
        return Err(PcmError::NotSampleAligned {
            length: payload.len(),
            sample_bytes: width,
        });
    }
    payload
        .chunks_exact(width)
        .map(|chunk| {
            let raw =
                decode_sample(chunk, bits, little_endian).ok_or(PcmError::UnsupportedBits(bits))?;
            Ok(to_i24(raw, bits))
        })
        .collect()
}

fn to_i24(raw: i32, bits: u16) -> i32 {
    match bits {
        16 => raw << 8,
        32 => raw >> 8,
        _ => raw,
    }
}

#[cfg(test)]
#[path = "pcm_input/tests.rs"]
mod tests;
