use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PcmError {
    UnsupportedBits(u16),
    NotSampleAligned { length: usize, sample_bytes: usize },
}

impl fmt::Display for PcmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedBits(bits) => write!(f, "unsupported PCM sample width: {bits} bits"),
            Self::NotSampleAligned {
                length,
                sample_bytes,
            } => write!(
                f,
                "PCM buffer length {length} is not a multiple of {sample_bytes} bytes"
            ),
        }
    }
}

impl std::error::Error for PcmError {}

pub fn sample_bytes(bits: u16) -> Option<usize> {
    match bits {
        16 => Some(2),
        24 => Some(3),
        32 => Some(4),
        _ => None,
    }
}

pub fn decode_be_sample(input: &[u8], bits: u16) -> Option<i32> {
    let width = sample_bytes(bits)?;
    let bytes = input.get(..width)?;
    match bits {
        16 => Some(i16::from_be_bytes([bytes[0], bytes[1]]) as i32),
        24 => {
            let value =
                (i32::from(bytes[0]) << 16) | (i32::from(bytes[1]) << 8) | i32::from(bytes[2]);
            Some((value << 8) >> 8)
        }
        32 => Some(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        _ => None,
    }
}

pub fn encode_le_sample(value: i32, bits: u16, output: &mut [u8]) -> bool {
    let width = match sample_bytes(bits) {
        Some(width) => width,
        None => return false,
    };
    let bytes = match output.get_mut(..width) {
        Some(bytes) => bytes,
        None => return false,
    };
    match bits {
        16 => bytes.copy_from_slice(&(value as i16).to_le_bytes()),
        24 => {
            let value = value as u32 & 0x00ff_ffff;
            bytes[0] = value as u8;
            bytes[1] = (value >> 8) as u8;
            bytes[2] = (value >> 16) as u8;
        }
        32 => bytes.copy_from_slice(&value.to_le_bytes()),
        _ => return false,
    }
    true
}

pub fn encode_be_sample(value: i32, bits: u16, output: &mut [u8]) -> bool {
    let width = match sample_bytes(bits) {
        Some(width) => width,
        None => return false,
    };
    let bytes = match output.get_mut(..width) {
        Some(bytes) => bytes,
        None => return false,
    };
    match bits {
        16 => bytes.copy_from_slice(&(value as i16).to_be_bytes()),
        24 => {
            let value = value as u32 & 0x00ff_ffff;
            bytes[0] = (value >> 16) as u8;
            bytes[1] = (value >> 8) as u8;
            bytes[2] = value as u8;
        }
        32 => bytes.copy_from_slice(&value.to_be_bytes()),
        _ => return false,
    }
    true
}

pub fn convert_be_to_le(
    input: &[u8],
    input_bits: u16,
    output_bits: u16,
) -> Result<Vec<u8>, PcmError> {
    convert_be(input, input_bits, output_bits, encode_le_sample)
}

pub fn convert_be_to_be(
    input: &[u8],
    input_bits: u16,
    output_bits: u16,
) -> Result<Vec<u8>, PcmError> {
    convert_be(input, input_bits, output_bits, encode_be_sample)
}

fn convert_be(
    input: &[u8],
    input_bits: u16,
    output_bits: u16,
    encode: fn(i32, u16, &mut [u8]) -> bool,
) -> Result<Vec<u8>, PcmError> {
    let input_width = sample_bytes(input_bits).ok_or(PcmError::UnsupportedBits(input_bits))?;
    let output_width = sample_bytes(output_bits).ok_or(PcmError::UnsupportedBits(output_bits))?;
    if !input.len().is_multiple_of(input_width) {
        return Err(PcmError::NotSampleAligned {
            length: input.len(),
            sample_bytes: input_width,
        });
    }

    let sample_count = input.len() / input_width;
    let mut output = vec![0u8; sample_count * output_width];
    for (source, target) in input
        .chunks_exact(input_width)
        .zip(output.chunks_exact_mut(output_width))
    {
        let sample =
            decode_be_sample(source, input_bits).ok_or(PcmError::UnsupportedBits(input_bits))?;
        let scaled = if output_bits > input_bits {
            sample << (output_bits - input_bits)
        } else {
            sample >> (input_bits - output_bits)
        };
        if !encode(scaled, output_bits, target) {
            return Err(PcmError::UnsupportedBits(output_bits));
        }
    }
    Ok(output)
}

#[cfg(test)]
#[path = "pcm/tests.rs"]
mod tests;
