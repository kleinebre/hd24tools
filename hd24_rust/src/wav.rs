use std::fmt;
use std::fs;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;

use crate::pcm::{PcmError, sample_bytes};
use crate::pcm_input::{PcmInput, SampleFormat, decode_samples};

pub const WAV_HEADER_BYTES: u64 = 44;

const FORMAT_PCM: u16 = 1;
const FORMAT_IEEE_FLOAT: u16 = 3;

#[derive(Debug)]
pub enum WavError {
    Io(io::Error),
    Invalid(&'static str),
    UnsupportedFormat(u16),
    UnsupportedBits(u16),
    Truncated,
}

impl fmt::Display for WavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Invalid(reason) => write!(f, "invalid WAV file: {reason}"),
            Self::UnsupportedFormat(tag) => write!(f, "unsupported WAV format tag: {tag}"),
            Self::UnsupportedBits(bits) => write!(f, "unsupported WAV sample width: {bits} bits"),
            Self::Truncated => write!(f, "WAV file is truncated"),
        }
    }
}

impl std::error::Error for WavError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for WavError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// Decoded WAV samples; retained as an alias for existing callers.
pub type WavPcm = PcmInput;

#[derive(Debug, Clone, Copy)]
struct FormatChunk {
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    format: SampleFormat,
}

/// Read a WAV file from disk using [`read_pcm_wav`].
pub fn read_pcm_wav_file(path: impl AsRef<Path>) -> Result<WavPcm, WavError> {
    let bytes = fs::read(path)?;
    read_pcm_wav(&bytes)
}

/// Read canonical PCM or 32-bit float WAV data and normalize samples to 24-bit.
pub fn read_pcm_wav(data: &[u8]) -> Result<WavPcm, WavError> {
    let (format, payload) = parse_chunks(data)?;
    let samples = match format.format {
        SampleFormat::Pcm => decode_pcm_samples(payload, format.bits_per_sample)?,
        SampleFormat::Float => decode_float_samples(payload)?,
    };
    Ok(WavPcm {
        channels: format.channels,
        sample_rate: format.sample_rate,
        bits_per_sample: format.bits_per_sample,
        format: format.format,
        samples,
    })
}

fn parse_chunks(data: &[u8]) -> Result<(FormatChunk, &[u8]), WavError> {
    if data.len() < 12 {
        return Err(WavError::Truncated);
    }
    if &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err(WavError::Invalid("missing RIFF/WAVE header"));
    }

    let mut position = 12;
    let mut format = None;
    let mut payload = None;
    while position + 8 <= data.len() {
        let size = read_u32(&data[position + 4..position + 8]) as usize;
        let start = position + 8;
        let end = start
            .checked_add(size)
            .ok_or(WavError::Invalid("chunk size overflows"))?;
        let chunk = data.get(start..end).ok_or(WavError::Truncated)?;
        match &data[position..position + 4] {
            b"fmt " if format.is_none() => format = Some(parse_fmt(chunk)?),
            b"data" if payload.is_none() => payload = Some(chunk),
            _ => {}
        }
        let padded = end
            .checked_add(size & 1)
            .ok_or(WavError::Invalid("chunk size overflows"))?;
        if padded > data.len() {
            if end == data.len() {
                break;
            }
            return Err(WavError::Truncated);
        }
        position = padded;
    }

    let format = format.ok_or(WavError::Invalid("missing fmt chunk"))?;
    let payload = payload.ok_or(WavError::Invalid("missing data chunk"))?;
    Ok((format, payload))
}

fn parse_fmt(chunk: &[u8]) -> Result<FormatChunk, WavError> {
    if chunk.len() < 16 {
        return Err(WavError::Truncated);
    }
    let tag = read_u16(&chunk[0..2]);
    let format = match tag {
        FORMAT_PCM => SampleFormat::Pcm,
        FORMAT_IEEE_FLOAT => SampleFormat::Float,
        _ => return Err(WavError::UnsupportedFormat(tag)),
    };
    let channels = read_u16(&chunk[2..4]);
    if channels == 0 {
        return Err(WavError::Invalid("channel count is zero"));
    }
    let sample_rate = read_u32(&chunk[4..8]);
    if sample_rate == 0 {
        return Err(WavError::Invalid("sample rate is zero"));
    }
    let bits = read_u16(&chunk[14..16]);
    let width = sample_bytes(bits).ok_or(WavError::UnsupportedBits(bits))?;
    let expected = usize::from(channels) * width;
    let block_align = read_u16(&chunk[12..14]);
    if usize::from(block_align) != expected {
        return Err(WavError::Invalid(
            "block align does not match the sample format",
        ));
    }
    Ok(FormatChunk {
        channels,
        sample_rate,
        bits_per_sample: bits,
        format,
    })
}

fn decode_pcm_samples(payload: &[u8], bits: u16) -> Result<Vec<i32>, WavError> {
    decode_samples(payload, bits, true).map_err(map_pcm_error)
}

fn decode_float_samples(payload: &[u8]) -> Result<Vec<i32>, WavError> {
    if !payload.len().is_multiple_of(4) {
        return Err(WavError::Invalid("audio data is not sample aligned"));
    }
    const MAX: f64 = 8_388_607.0;
    payload
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| {
            let value = f32::from_le_bytes(*chunk);
            Ok((f64::from(value) * MAX).clamp(-MAX, MAX) as i32)
        })
        .collect()
}

fn map_pcm_error(error: PcmError) -> WavError {
    match error {
        PcmError::UnsupportedBits(bits) => WavError::UnsupportedBits(bits),
        PcmError::NotSampleAligned { .. } => WavError::Invalid("audio data is not sample aligned"),
    }
}

fn read_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

pub struct WavWriter<W: Write + Seek> {
    writer: W,
    channels: u16,
    sample_rate: u32,
    format_tag: u16,
    bits_per_sample: u16,
    block_align: u16,
    byte_rate: u32,
    data_bytes: u64,
}

impl<W: Write + Seek> WavWriter<W> {
    pub fn new(
        writer: W,
        channels: u16,
        sample_rate: u32,
        bits_per_sample: u16,
    ) -> io::Result<Self> {
        Self::new_tagged(writer, channels, sample_rate, bits_per_sample, FORMAT_PCM)
    }

    pub fn new_float(writer: W, channels: u16, sample_rate: u32) -> io::Result<Self> {
        Self::new_tagged(writer, channels, sample_rate, 32, FORMAT_IEEE_FLOAT)
    }

    pub fn write_pcm(&mut self, data: &[u8]) -> io::Result<()> {
        if self.format_tag != FORMAT_PCM {
            return Err(invalid_input("PCM data requires a PCM writer"));
        }
        self.write_bytes(data)
    }

    pub fn write_f32_frames(&mut self, frames: &[f32]) -> io::Result<()> {
        if self.format_tag != FORMAT_IEEE_FLOAT {
            return Err(invalid_input("float frames require a float writer"));
        }
        if !frames.len().is_multiple_of(usize::from(self.channels)) {
            return Err(invalid_input("float frames are not frame aligned"));
        }
        let byte_count = frames
            .len()
            .checked_mul(4)
            .ok_or_else(|| invalid_input("float frame buffer is too large"))?;
        let data_bytes = self.prepare_write(byte_count)?;
        let mut scratch = [0u8; 4096];
        for chunk in frames.chunks(scratch.len() / 4) {
            for (target, value) in scratch.as_chunks_mut::<4>().0.iter_mut().zip(chunk) {
                target.copy_from_slice(&value.to_le_bytes());
            }
            self.writer.write_all(&scratch[..chunk.len() * 4])?;
        }
        self.data_bytes = data_bytes;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<W> {
        self.write_header(self.data_bytes)?;
        self.writer.seek(SeekFrom::End(0))?;
        Ok(self.writer)
    }

    fn new_tagged(
        writer: W,
        channels: u16,
        sample_rate: u32,
        bits_per_sample: u16,
        format_tag: u16,
    ) -> io::Result<Self> {
        if channels == 0 {
            return Err(invalid_input("channel count must be non-zero"));
        }
        if sample_rate == 0 {
            return Err(invalid_input("sample rate must be non-zero"));
        }
        let sample_bytes = match (format_tag, bits_per_sample) {
            (FORMAT_PCM, 16) => 2,
            (FORMAT_PCM, 24) => 3,
            (FORMAT_PCM, 32) | (FORMAT_IEEE_FLOAT, 32) => 4,
            _ => return Err(invalid_input("unsupported WAV sample format")),
        };
        let block_align = u32::from(channels) * sample_bytes;
        let block_align = u16::try_from(block_align)
            .map_err(|_| invalid_input("channel count and sample width are too large"))?;
        let byte_rate = sample_rate
            .checked_mul(u32::from(block_align))
            .ok_or_else(|| invalid_input("WAV byte rate overflows"))?;

        let mut wav = Self {
            writer,
            channels,
            sample_rate,
            format_tag,
            bits_per_sample,
            block_align,
            byte_rate,
            data_bytes: 0,
        };
        wav.write_header(0)?;
        Ok(wav)
    }

    fn write_bytes(&mut self, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let data_bytes = self.prepare_write(data.len())?;
        self.writer.write_all(data)?;
        self.data_bytes = data_bytes;
        Ok(())
    }

    fn prepare_write(&self, byte_count: usize) -> io::Result<u64> {
        if !byte_count.is_multiple_of(usize::from(self.block_align)) {
            return Err(invalid_input("audio data is not frame aligned"));
        }
        let data_bytes = self
            .data_bytes
            .checked_add(byte_count as u64)
            .ok_or_else(|| invalid_input("WAV data size overflows"))?;
        if data_bytes > u64::from(u32::MAX) - 36 {
            return Err(invalid_input("WAV data exceeds the 4 GiB RIFF limit"));
        }
        Ok(data_bytes)
    }

    fn write_header(&mut self, data_bytes: u64) -> io::Result<()> {
        let data_size = data_bytes as u32;
        let riff_size = data_size + 36;
        self.writer.seek(SeekFrom::Start(0))?;
        self.writer.write_all(b"RIFF")?;
        self.writer.write_all(&riff_size.to_le_bytes())?;
        self.writer.write_all(b"WAVE")?;
        self.writer.write_all(b"fmt ")?;
        self.writer.write_all(&16u32.to_le_bytes())?;
        self.writer.write_all(&self.format_tag.to_le_bytes())?;
        self.writer.write_all(&self.channels.to_le_bytes())?;
        self.writer.write_all(&self.sample_rate.to_le_bytes())?;
        self.writer.write_all(&self.byte_rate.to_le_bytes())?;
        self.writer.write_all(&self.block_align.to_le_bytes())?;
        self.writer.write_all(&self.bits_per_sample.to_le_bytes())?;
        self.writer.write_all(b"data")?;
        self.writer.write_all(&data_size.to_le_bytes())?;
        Ok(())
    }
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
#[path = "wav/tests.rs"]
mod tests;
