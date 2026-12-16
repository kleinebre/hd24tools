//! SMPTE ST 12-1 linear timecode (LTC) generation.
//!
//! The C++ `SMPTEgenerator` divides the sample rate by the bit rate and frame
//! rate with integer truncation. At 44.1 kHz and 88.2 kHz that makes the last
//! samples of each frame address a bit outside the 80-bit word. This module
//! derives every bit position with exact integer ratios instead, and builds the
//! code word directly from the standard bit assignments.
//!
//! [`LtcFrame`] builds a single 80-bit code word, [`sample_position`] maps an
//! audio sample to a bit cell, and [`LtcGenerator`] yields a bipolar biphase
//! mark signal suitable for striping an audio track.

use std::fmt;

/// Number of bits in one LTC code word.
pub const LTC_BITS: usize = 80;
/// LTC synchronization word occupying bits 64 through 79.
pub const LTC_SYNC_WORD: [u8; 16] = [0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 1];
/// Peak amplitude of a generated LTC audio sample.
pub const LTC_AMPLITUDE: i32 = 2_000_000;

const USER_BIT_OFFSETS: [usize; 8] = [4, 12, 20, 28, 36, 44, 52, 60];

/// Reasons an LTC frame or sample position cannot be produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmpteError {
    /// Hours, minutes, seconds or frames are outside their valid range.
    InvalidTimecode,
    /// A user-data nibble is larger than 15.
    InvalidUserBits,
    /// The audio sample rate is zero.
    InvalidSampleRate,
}

impl fmt::Display for SmpteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTimecode => write!(f, "invalid SMPTE timecode"),
            Self::InvalidUserBits => write!(f, "LTC user bits must be 4-bit values"),
            Self::InvalidSampleRate => write!(f, "audio sample rate must be positive"),
        }
    }
}

impl std::error::Error for SmpteError {}

/// Nominal LTC frame rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameRate {
    /// 24 frames per second.
    Fps24,
    /// 25 frames per second.
    Fps25,
    /// 30 frames per second, the HD24 default.
    Fps30,
}

impl FrameRate {
    /// Return the nominal frames per second.
    pub const fn per_second(self) -> u32 {
        match self {
            Self::Fps24 => 24,
            Self::Fps25 => 25,
            Self::Fps30 => 30,
        }
    }

    const fn polarity_bit(self) -> usize {
        match self {
            Self::Fps25 => 59,
            Self::Fps24 | Self::Fps30 => 27,
        }
    }
}

/// A non-drop-frame time address.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Timecode {
    /// Hour in the range 0 through 23.
    pub hours: u8,
    /// Minute in the range 0 through 59.
    pub minutes: u8,
    /// Second in the range 0 through 59.
    pub seconds: u8,
    /// Frame in the range 0 through 29.
    pub frames: u8,
}

impl Timecode {
    /// Build a time address, rejecting out-of-range fields.
    pub fn new(hours: u8, minutes: u8, seconds: u8, frames: u8) -> Result<Self, SmpteError> {
        let timecode = Self {
            hours,
            minutes,
            seconds,
            frames,
        };
        if !timecode.is_valid() {
            return Err(SmpteError::InvalidTimecode);
        }
        Ok(timecode)
    }

    /// Derive a time address from a non-drop frame count.
    pub fn from_frame_number(frame: u64, frame_rate: FrameRate) -> Self {
        let fps = frame_rate.per_second();
        let number = u128::from(frame);
        let total_seconds = number / u128::from(fps);
        Self {
            hours: ((total_seconds / 3600) % 24) as u8,
            minutes: ((total_seconds / 60) % 60) as u8,
            seconds: (total_seconds % 60) as u8,
            frames: (number % u128::from(fps)) as u8,
        }
    }

    /// Convert a time address to a non-drop frame count.
    pub const fn to_frame_number(self, frame_rate: FrameRate) -> u64 {
        let seconds = self.hours as u64 * 3600 + self.minutes as u64 * 60 + self.seconds as u64;
        seconds * frame_rate.per_second() as u64 + self.frames as u64
    }

    fn is_valid(&self) -> bool {
        self.hours <= 23 && self.minutes <= 59 && self.seconds <= 59 && self.frames <= 29
    }
}

/// One standard 80-bit LTC code word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LtcFrame {
    /// Code word bits in transmission order, least numbered bit first.
    pub bits: [u8; LTC_BITS],
}

impl LtcFrame {
    /// Build a code word with explicit user-data nibbles.
    pub fn new(
        timecode: Timecode,
        frame_rate: FrameRate,
        user_bits: [u8; 8],
    ) -> Result<Self, SmpteError> {
        if !timecode.is_valid() || u32::from(timecode.frames) >= frame_rate.per_second() {
            return Err(SmpteError::InvalidTimecode);
        }
        if user_bits.iter().any(|nibble| *nibble > 0x0f) {
            return Err(SmpteError::InvalidUserBits);
        }
        Ok(build_frame(timecode, frame_rate, user_bits))
    }

    /// Build a code word with all user-data groups set to zero.
    pub fn from_timecode(timecode: Timecode, frame_rate: FrameRate) -> Result<Self, SmpteError> {
        Self::new(timecode, frame_rate, [0; 8])
    }
}

fn build_frame(timecode: Timecode, frame_rate: FrameRate, user_bits: [u8; 8]) -> LtcFrame {
    let mut bits = [0u8; LTC_BITS];
    set_bit_field(&mut bits, 0, timecode.frames % 10, 4);
    set_bit_field(&mut bits, 8, timecode.frames / 10, 2);
    set_bit_field(&mut bits, 16, timecode.seconds % 10, 4);
    set_bit_field(&mut bits, 24, timecode.seconds / 10, 3);
    set_bit_field(&mut bits, 32, timecode.minutes % 10, 4);
    set_bit_field(&mut bits, 40, timecode.minutes / 10, 3);
    set_bit_field(&mut bits, 48, timecode.hours % 10, 4);
    set_bit_field(&mut bits, 56, timecode.hours / 10, 2);
    for (offset, nibble) in USER_BIT_OFFSETS.iter().zip(user_bits.iter()) {
        set_bit_field(&mut bits, *offset, *nibble, 4);
    }
    bits[64..].copy_from_slice(&LTC_SYNC_WORD);

    let polarity = frame_rate.polarity_bit();
    let zeros = (0..64)
        .filter(|index| *index != polarity && bits[*index] == 0)
        .count();
    if zeros % 2 == 1 {
        bits[polarity] = 1;
    }
    LtcFrame { bits }
}

fn set_bit_field(bits: &mut [u8; LTC_BITS], offset: usize, value: u8, width: usize) {
    for index in 0..width {
        bits[offset + index] = (value >> index) & 1;
    }
}

/// The bit cell containing one audio sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SamplePosition {
    /// Non-drop frame number since the start of the stream.
    pub frame: u64,
    /// Bit index inside the 80-bit code word.
    pub bit: usize,
    /// Whether the sample is in the first half of the bit cell.
    pub first_half: bool,
}

/// Map an audio sample to a bit cell using exact integer ratios.
pub fn sample_position(
    sample: u64,
    sample_rate: u32,
    frame_rate: FrameRate,
) -> Result<SamplePosition, SmpteError> {
    if sample_rate == 0 {
        return Err(SmpteError::InvalidSampleRate);
    }
    Ok(unchecked_position(sample, sample_rate, frame_rate))
}

fn unchecked_position(sample: u64, sample_rate: u32, frame_rate: FrameRate) -> SamplePosition {
    let rate = u128::from(sample_rate);
    let ticks = u128::from(sample) * LTC_BITS as u128 * u128::from(frame_rate.per_second());
    let bit_index = ticks / rate;
    let phase = ticks % rate;
    SamplePosition {
        frame: (bit_index / LTC_BITS as u128) as u64,
        bit: (bit_index % LTC_BITS as u128) as usize,
        first_half: phase * 2 < rate,
    }
}

/// Return the time address encoded at an audio sample.
pub fn timecode_at_sample(
    sample: u64,
    sample_rate: u32,
    frame_rate: FrameRate,
) -> Result<Timecode, SmpteError> {
    let position = sample_position(sample, sample_rate, frame_rate)?;
    Ok(Timecode::from_frame_number(position.frame, frame_rate))
}

/// Return the code-word bit encoded at an audio sample.
pub fn bit_at_sample(
    sample: u64,
    sample_rate: u32,
    frame_rate: FrameRate,
) -> Result<u8, SmpteError> {
    let position = sample_position(sample, sample_rate, frame_rate)?;
    Ok(frame_at_position(position, frame_rate, 0).bits[position.bit])
}

/// Return the biphase mark level at an audio sample.
///
/// A transition occurs at every bit boundary and at the midpoint of every
/// logical one. Complete code words contain an even number of ones because of
/// the polarity correction bit, so only the current word affects the level.
pub fn level_at_sample(
    sample: u64,
    sample_rate: u32,
    frame_rate: FrameRate,
) -> Result<bool, SmpteError> {
    let position = sample_position(sample, sample_rate, frame_rate)?;
    Ok(unchecked_level(position, frame_rate, 0))
}

fn frame_at_position(
    position: SamplePosition,
    frame_rate: FrameRate,
    start_frame: u64,
) -> LtcFrame {
    let frame_number = start_frame.wrapping_add(position.frame);
    let timecode = Timecode::from_frame_number(frame_number, frame_rate);
    build_frame(timecode, frame_rate, [0; 8])
}

fn unchecked_level(position: SamplePosition, frame_rate: FrameRate, start_frame: u64) -> bool {
    let frame = frame_at_position(position, frame_rate, start_frame);
    let bit = frame.bits[position.bit];
    let ones_before = frame.bits[..position.bit]
        .iter()
        .copied()
        .map(usize::from)
        .sum::<usize>();
    let transitions = position.bit + ones_before + usize::from(!position.first_half && bit == 1);
    transitions.is_multiple_of(2)
}

/// Map a biphase mark level to a bipolar audio sample.
pub const fn sample_value(level: bool) -> i32 {
    if level { LTC_AMPLITUDE } else { -LTC_AMPLITUDE }
}

/// Infinite iterator over the samples of a generated LTC signal.
#[derive(Debug, Clone)]
pub struct LtcGenerator {
    sample_rate: u32,
    frame_rate: FrameRate,
    start_frame: u64,
    next_sample: u64,
}

impl LtcGenerator {
    /// Create a generator starting at 00:00:00:00 with all user bits zero.
    pub fn new(sample_rate: u32, frame_rate: FrameRate) -> Result<Self, SmpteError> {
        sample_position(0, sample_rate, frame_rate)?;
        Ok(Self {
            sample_rate,
            frame_rate,
            start_frame: 0,
            next_sample: 0,
        })
    }

    /// Create a generator whose first frame is the supplied time address.
    pub fn with_start_timecode(
        sample_rate: u32,
        frame_rate: FrameRate,
        start: Timecode,
    ) -> Result<Self, SmpteError> {
        LtcFrame::from_timecode(start, frame_rate)?;
        let mut generator = Self::new(sample_rate, frame_rate)?;
        generator.start_frame = start.to_frame_number(frame_rate);
        Ok(generator)
    }
}

impl Iterator for LtcGenerator {
    type Item = i32;

    fn next(&mut self) -> Option<Self::Item> {
        let sample = self.next_sample;
        self.next_sample = self.next_sample.wrapping_add(1);
        let position = unchecked_position(sample, self.sample_rate, self.frame_rate);
        Some(sample_value(unchecked_level(
            position,
            self.frame_rate,
            self.start_frame,
        )))
    }
}

#[cfg(test)]
#[path = "smpte/tests.rs"]
mod tests;
