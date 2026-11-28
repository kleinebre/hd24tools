use std::fmt;
use std::fs;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;

use crate::pcm::{PcmError, sample_bytes};
use crate::pcm_input::{PcmInput, SampleFormat, decode_samples};

/// Bytes written before the sound data chunk by [`AiffWriter`].
pub const AIFF_HEADER_BYTES: u64 = 54;

const SAMPLE_BYTES: u64 = 3;

/// Streaming writer for uncompressed big-endian 24-bit AIFF files.
pub struct AiffWriter<W: Write + Seek> {
    writer: W,
    channels: u16,
    sample_rate: u32,
    frames: u32,
    data_bytes: u64,
}

impl<W: Write + Seek> AiffWriter<W> {
    /// Write a placeholder header and prepare for `write_be24` calls.
    pub fn new(writer: W, channels: u16, sample_rate: u32) -> io::Result<Self> {
        if channels == 0 {
            return Err(invalid_input("channel count must be non-zero"));
        }
        if sample_rate == 0 {
            return Err(invalid_input("sample rate must be non-zero"));
        }
        let mut aiff = Self {
            writer,
            channels,
            sample_rate,
            frames: 0,
            data_bytes: 0,
        };
        aiff.write_header()?;
        Ok(aiff)
    }

    /// Append frame-aligned big-endian 24-bit samples.
    pub fn write_be24(&mut self, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let frame_bytes = u64::from(self.channels) * SAMPLE_BYTES;
        if !(data.len() as u64).is_multiple_of(frame_bytes) {
            return Err(invalid_input("AIFF data is not frame aligned"));
        }
        let added_frames = data.len() as u64 / frame_bytes;
        let frames = u64::from(self.frames)
            .checked_add(added_frames)
            .ok_or_else(|| invalid_input("AIFF frame count overflows"))?;
        self.frames =
            u32::try_from(frames).map_err(|_| invalid_input("AIFF frame count overflows"))?;
        self.data_bytes = self
            .data_bytes
            .checked_add(data.len() as u64)
            .ok_or_else(|| invalid_input("AIFF data size overflows"))?;
        self.writer.write_all(data)
    }

    /// Rewrite header lengths and return the underlying writer.
    pub fn finish(mut self) -> io::Result<W> {
        self.write_header()?;
        self.writer.seek(SeekFrom::End(0))?;
        Ok(self.writer)
    }

    fn write_header(&mut self) -> io::Result<()> {
        let file_bytes = AIFF_HEADER_BYTES
            .checked_add(self.data_bytes)
            .ok_or_else(|| invalid_input("AIFF file size overflows"))?;
        let form_size = u32::try_from(file_bytes - 8)
            .map_err(|_| invalid_input("AIFF file size exceeds 4 GiB"))?;
        let ssnd_size = u32::try_from(self.data_bytes + 8)
            .map_err(|_| invalid_input("AIFF data size exceeds 4 GiB"))?;
        self.writer.seek(SeekFrom::Start(0))?;
        self.writer.write_all(b"FORM")?;
        self.writer.write_all(&form_size.to_be_bytes())?;
        self.writer.write_all(b"AIFFCOMM")?;
        self.writer.write_all(&18u32.to_be_bytes())?;
        self.writer.write_all(&self.channels.to_be_bytes())?;
        self.writer.write_all(&self.frames.to_be_bytes())?;
        self.writer.write_all(&24u16.to_be_bytes())?;
        self.writer.write_all(&extended80(self.sample_rate))?;
        self.writer.write_all(b"SSND")?;
        self.writer.write_all(&ssnd_size.to_be_bytes())?;
        self.writer.write_all(&0u32.to_be_bytes())?;
        self.writer.write_all(&0u32.to_be_bytes())?;
        Ok(())
    }
}

/// Errors while reading AIFF or uncompressed AIFC input files.
#[derive(Debug)]
pub enum AiffError {
    /// The source file could not be read.
    Io(io::Error),
    /// A required chunk or field is inconsistent.
    Invalid(&'static str),
    /// The COMM chunk declares an unsupported sample width.
    UnsupportedBits(u16),
    /// The AIFC compression type is not `NONE` or `sowt`.
    UnsupportedCompression([u8; 4]),
    /// The file ends inside a required chunk.
    Truncated,
}

impl fmt::Display for AiffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Invalid(reason) => write!(f, "invalid AIFF file: {reason}"),
            Self::UnsupportedBits(bits) => write!(f, "unsupported AIFF sample width: {bits} bits"),
            Self::UnsupportedCompression(compression) => write!(
                f,
                "unsupported AIFC compression: {}",
                String::from_utf8_lossy(compression)
            ),
            Self::Truncated => write!(f, "AIFF file is truncated"),
        }
    }
}

impl std::error::Error for AiffError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for AiffError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// Read an AIFF file from disk using [`read_pcm_aiff`].
pub fn read_pcm_aiff_file(path: impl AsRef<Path>) -> Result<PcmInput, AiffError> {
    let bytes = fs::read(path)?;
    read_pcm_aiff(&bytes)
}

/// Read AIFF or uncompressed AIFC PCM and normalize samples to 24-bit.
pub fn read_pcm_aiff(data: &[u8]) -> Result<PcmInput, AiffError> {
    if data.len() < 12 || &data[0..4] != b"FORM" {
        return Err(AiffError::Invalid("missing FORM header"));
    }
    let aifc = &data[8..12] == b"AIFC";
    if !aifc && &data[8..12] != b"AIFF" {
        return Err(AiffError::Invalid("missing AIFF or AIFC form type"));
    }

    let mut comm = None;
    let mut payload = None;
    let mut position = 12;
    while position + 8 <= data.len() {
        let size = be_u32(&data[position + 4..position + 8]) as usize;
        let start = position + 8;
        let end = start
            .checked_add(size)
            .ok_or(AiffError::Invalid("chunk size overflows"))?;
        let chunk = data.get(start..end).ok_or(AiffError::Truncated)?;
        match &data[position..position + 4] {
            b"COMM" if comm.is_none() => comm = Some(parse_comm(chunk, aifc)?),
            b"SSND" if payload.is_none() => payload = Some(extract_ssnd(chunk)?),
            _ => {}
        }
        let padded = end
            .checked_add(size & 1)
            .ok_or(AiffError::Invalid("chunk size overflows"))?;
        if padded > data.len() {
            if end == data.len() {
                break;
            }
            return Err(AiffError::Truncated);
        }
        position = padded;
    }

    let comm = comm.ok_or(AiffError::Invalid("missing COMM chunk"))?;
    let payload = payload.ok_or(AiffError::Invalid("missing SSND chunk"))?;
    let samples = decode_samples(payload, comm.bits, comm.little_endian).map_err(map_pcm_error)?;
    Ok(PcmInput {
        channels: comm.channels,
        sample_rate: comm.sample_rate,
        bits_per_sample: comm.bits,
        format: SampleFormat::Pcm,
        samples,
    })
}

#[derive(Debug, Clone, Copy)]
struct CommChunk {
    channels: u16,
    bits: u16,
    sample_rate: u32,
    little_endian: bool,
}

fn parse_comm(chunk: &[u8], aifc: bool) -> Result<CommChunk, AiffError> {
    if chunk.len() < 18 {
        return Err(AiffError::Truncated);
    }
    let channels = be_u16(&chunk[0..2]);
    if channels == 0 {
        return Err(AiffError::Invalid("channel count is zero"));
    }
    let bits = be_u16(&chunk[6..8]);
    sample_bytes(bits).ok_or(AiffError::UnsupportedBits(bits))?;
    let sample_rate = extended_rate(&chunk[8..18])?;
    let little_endian = if aifc {
        let compression = chunk.get(18..22).ok_or(AiffError::Truncated)?;
        match compression {
            b"NONE" => false,
            b"sowt" => true,
            other => {
                let mut code = [0u8; 4];
                code.copy_from_slice(other);
                return Err(AiffError::UnsupportedCompression(code));
            }
        }
    } else {
        false
    };
    Ok(CommChunk {
        channels,
        bits,
        sample_rate,
        little_endian,
    })
}

fn extract_ssnd(chunk: &[u8]) -> Result<&[u8], AiffError> {
    if chunk.len() < 8 {
        return Err(AiffError::Truncated);
    }
    let offset = be_u32(&chunk[0..4]) as usize;
    let block_size = be_u32(&chunk[4..8]);
    if block_size != 0 {
        return Err(AiffError::Invalid("unsupported SSND block layout"));
    }
    chunk.get(offset + 8..).ok_or(AiffError::Truncated)
}

fn extended_rate(bytes: &[u8]) -> Result<u32, AiffError> {
    let exponent = i32::from(be_u16(&bytes[0..2])) - 16_383;
    let Some(mantissa_bytes) = bytes.get(2..10) else {
        return Err(AiffError::Truncated);
    };
    let mantissa = u64::from_be_bytes([
        mantissa_bytes[0],
        mantissa_bytes[1],
        mantissa_bytes[2],
        mantissa_bytes[3],
        mantissa_bytes[4],
        mantissa_bytes[5],
        mantissa_bytes[6],
        mantissa_bytes[7],
    ]);
    if mantissa == 0 {
        return Err(AiffError::Invalid("invalid sample rate"));
    }
    let rate = mantissa as f64 * 2_f64.powi(exponent - 63);
    if !rate.is_finite() || rate <= 0.0 || rate > f64::from(u32::MAX) {
        return Err(AiffError::Invalid("invalid sample rate"));
    }
    Ok(rate.round() as u32)
}

fn be_u16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn map_pcm_error(error: PcmError) -> AiffError {
    match error {
        PcmError::UnsupportedBits(bits) => AiffError::UnsupportedBits(bits),
        PcmError::NotSampleAligned { .. } => AiffError::Invalid("audio data is not sample aligned"),
    }
}

fn extended80(rate: u32) -> [u8; 10] {
    let mut bytes = [0u8; 10];
    if rate <= 1 {
        bytes[0] = 0x3f;
        bytes[1] = 0xff;
        bytes[2] = 0x80;
        return bytes;
    }
    bytes[0] = 0x40;
    let mut mask = 0x4000_0000u32;
    if rate >= mask {
        bytes[1] = 0x1d;
        return bytes;
    }
    let mut count = 0;
    while rate & mask == 0 {
        mask >>= 1;
        count += 1;
    }
    let mantissa = rate << (count + 1);
    bytes[1] = 29 - count;
    bytes[2..6].copy_from_slice(&mantissa.to_be_bytes()[..4]);
    bytes
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
#[path = "aiff/tests.rs"]
mod tests;
