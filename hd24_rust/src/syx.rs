//! Decoder for Alesis HD24 `.syx` OS update files.
//!
//! A `.syx` file is a MIDI SysEx message. It starts with [`SYSEX_START`],
//! followed by a nine-byte header, then groups of eight 7-bit bytes. Within
//! each group the first byte carries the high bits of the following seven
//! data bytes, most significant first. [`SYSEX_END`] terminates the message.
//!
//! The decoded binary starts with a header that stores the output length as a
//! big-endian 32-bit value at [`LENGTH_OFFSET`]. A length of zero means the
//! length is unknown, so decoding continues until [`SYSEX_END`] or the end of
//! the input.
//!
//! HD24 OS images also carry a big-endian 32-bit checksum at
//! [`OS_CHECKSUM_OFFSET`]. It covers the code bytes from [`OS_CODE_OFFSET`] to
//! the declared length and is chosen so that the word sum plus the checksum
//! equals [`OS_CHECKSUM_TARGET`] modulo 2^32.

use std::fmt;

/// Byte that starts a MIDI SysEx message.
pub const SYSEX_START: u8 = 0xf0;
/// Byte that ends a MIDI SysEx message.
pub const SYSEX_END: u8 = 0xf7;
/// Number of leading input bytes skipped before the first 8-to-7 group.
pub const SYX_HEADER_LEN: usize = 9;
/// Fixed nine-byte prefix used by HD24 OS update files.
pub const SYX_PREFIX: [u8; SYX_HEADER_LEN] =
    [SYSEX_START, 0x00, 0x00, 0x0e, 0x20, 0x00, 0x00, 0x00, 0x01];
/// Offset of the big-endian output length inside the decoded binary.
pub const LENGTH_OFFSET: usize = 0x2c;
/// Offset of the big-endian 32-bit OS code checksum.
pub const OS_CHECKSUM_OFFSET: usize = 0x08;
/// End offset of the big-endian 32-bit OS code checksum.
pub const OS_CHECKSUM_END: usize = OS_CHECKSUM_OFFSET + 4;
/// Offset where the checksummed OS code starts.
pub const OS_CODE_OFFSET: usize = 0x30;
/// Constant target for the OS code checksum.
pub const OS_CHECKSUM_TARGET: u32 = 0x3a34_2133;

const GROUP_SIZE: usize = 8;
const LENGTH_END: usize = LENGTH_OFFSET + 4;

/// Result of decoding a `.syx` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedSyx {
    /// The decoded binary bytes.
    pub data: Vec<u8>,
    /// Sum of all decoded bytes modulo 256, matching the original tool.
    pub checksum: u8,
    /// Output length read from the decoded header, if non-zero.
    pub declared_length: Option<u32>,
    /// Whether decoding stopped at a [`SYSEX_END`] byte.
    pub terminated: bool,
}

/// Errors returned for invalid `.syx` input or HD24 OS image data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyxError {
    /// The input was empty.
    Empty,
    /// The input does not start with [`SYSEX_START`].
    NotSysEx,
    /// The input is too short to contain an HD24 OS header.
    TooShort,
    /// The input is too large for the 32-bit HD24 length field.
    TooLong,
}

impl fmt::Display for SyxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "input is empty"),
            Self::NotSysEx => write!(f, "input does not start with the SysEx F0 byte"),
            Self::TooShort => write!(f, "input is too short to be an HD24 OS image"),
            Self::TooLong => write!(f, "input is too large for the HD24 length field"),
        }
    }
}

impl std::error::Error for SyxError {}

/// Decode a `.syx` file into binary bytes.
///
/// Truncated input is decoded as far as possible instead of failing, because
/// the original tool also produced partial output for incomplete files.
pub fn decode_syx(input: &[u8]) -> Result<DecodedSyx, SyxError> {
    let Some(&first) = input.first() else {
        return Err(SyxError::Empty);
    };
    if first != SYSEX_START {
        return Err(SyxError::NotSysEx);
    }

    let body = input.get(SYX_HEADER_LEN..).unwrap_or(&[]);
    let mut data = Vec::new();
    let mut checksum = 0u8;
    let mut declared_length = None;
    let mut length_checked = false;
    let mut terminated = false;

    'groups: for group in body.chunks(GROUP_SIZE) {
        let Some((&msb, payload)) = group.split_first() else {
            continue;
        };
        let terminator = group.iter().position(|&byte| byte == SYSEX_END);
        if terminator == Some(0) {
            terminated = true;
            break;
        }

        let available = match terminator {
            Some(position) => position - 1,
            None => payload.len(),
        };
        let count = available.min(GROUP_SIZE - 1).min(payload.len());
        for (index, &byte) in payload.iter().take(count).enumerate() {
            let value = byte | high_bit(msb, index);
            data.push(value);
            checksum = checksum.wrapping_add(value);

            if !length_checked && data.len() >= LENGTH_END {
                length_checked = true;
                declared_length = read_declared_length(&data);
            }
            if reached_length(declared_length, data.len()) {
                break 'groups;
            }
        }

        if terminator.is_some() {
            terminated = true;
            break;
        }
    }

    Ok(DecodedSyx {
        data,
        checksum,
        declared_length,
        terminated,
    })
}

/// Encode binary bytes as an HD24 `.syx` update file.
///
/// The output uses [`SYX_PREFIX`] and 8-to-7 encoding. A final partial group is
/// encoded as-is; call [`pad_to_group`] first when a full final group is
/// preferred.
pub fn encode_syx(data: &[u8]) -> Vec<u8> {
    let groups = data.len().div_ceil(GROUP_SIZE - 1);
    let mut output = Vec::with_capacity(SYX_PREFIX.len() + data.len() + groups + 1);
    output.extend_from_slice(&SYX_PREFIX);
    for chunk in data.chunks(GROUP_SIZE - 1) {
        output.push(msb_byte(chunk));
        output.extend(chunk.iter().map(|&byte| byte & 0x7f));
    }
    output.push(SYSEX_END);
    output
}

/// Pad `data` with zero bytes until its length is a whole 7-byte group.
pub fn pad_to_group(data: &mut Vec<u8>) {
    let remainder = data.len() % (GROUP_SIZE - 1);
    if remainder == 0 {
        return;
    }
    data.resize(data.len() + (GROUP_SIZE - 1 - remainder), 0);
}

/// Compute the 32-bit checksum field for an HD24 OS image.
///
/// The checksum covers the code bytes from [`OS_CODE_OFFSET`] to the end of
/// `data` and is chosen so that `sum32be(code) + checksum` equals
/// [`OS_CHECKSUM_TARGET`] modulo 2^32. Returns `None` when `data` is shorter
/// than [`OS_CODE_OFFSET`].
pub fn os_checksum(data: &[u8]) -> Option<u32> {
    let code = data.get(OS_CODE_OFFSET..)?;
    Some(OS_CHECKSUM_TARGET.wrapping_sub(sum32be(code)))
}

/// Write the big-endian OS checksum field and return the checksum value.
pub fn apply_os_checksum(data: &mut [u8]) -> Result<u32, SyxError> {
    let checksum = os_checksum(data).ok_or(SyxError::TooShort)?;
    let field = data
        .get_mut(OS_CHECKSUM_OFFSET..OS_CHECKSUM_END)
        .ok_or(SyxError::TooShort)?;
    field.copy_from_slice(&checksum.to_be_bytes());
    Ok(checksum)
}

/// Write the big-endian OS payload length field and return the length.
pub fn set_os_length(data: &mut [u8]) -> Result<u32, SyxError> {
    let length = u32::try_from(data.len()).map_err(|_| SyxError::TooLong)?;
    let field = data
        .get_mut(LENGTH_OFFSET..LENGTH_END)
        .ok_or(SyxError::TooShort)?;
    field.copy_from_slice(&length.to_be_bytes());
    Ok(length)
}

fn msb_byte(chunk: &[u8]) -> u8 {
    chunk.iter().enumerate().fold(0u8, |msb, (index, &byte)| {
        msb | ((byte & 0x80) >> (index + 1))
    })
}

fn sum32be(data: &[u8]) -> u32 {
    data.as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| u32::from_be_bytes(*chunk))
        .fold(0u32, u32::wrapping_add)
}

fn high_bit(msb: u8, index: usize) -> u8 {
    if msb & (0x40 >> index) != 0 { 0x80 } else { 0 }
}

fn read_declared_length(data: &[u8]) -> Option<u32> {
    let bytes: [u8; 4] = data.get(LENGTH_OFFSET..LENGTH_END)?.try_into().ok()?;
    let length = u32::from_be_bytes(bytes);
    (length != 0).then_some(length)
}

fn reached_length(declared: Option<u32>, written: usize) -> bool {
    declared.is_some_and(|length| written >= length as usize)
}

#[cfg(test)]
#[path = "syx/tests.rs"]
mod tests;
