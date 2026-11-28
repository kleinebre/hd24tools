use crate::error::SectorError;
use crate::format::set_names;
use crate::fst::bytes::{legacy_name, name_to_string, read_i32_be, read_u32_be};
use crate::fst::locate_points::{LOCATE_POINT_COUNT, LocatePoint, parse_locate_points};
use crate::fst::swap::swap_words_in_place;
use crate::sector::{SECTOR_SIZE, SectorSource};

/// Number of metadata sectors in a song entry (allocation info follows).
pub const SONG_INFO_SECTORS: u32 = 2;
/// Number of bytes in a song entry's metadata.
pub const SONG_INFO_BYTES: usize = SECTOR_SIZE * SONG_INFO_SECTORS as usize;
/// Number of physical tracks tracked for slip.
pub const SONG_MAX_TRACKS: usize = 24;
/// Maximum track slip magnitude documented by ADATFS, in milliseconds.
pub const TRACK_SLIP_LIMIT_MS: i32 = 170;
/// Theoretical maximum number of audio blocks in a single song.
pub const MAX_AUDIO_BLOCKS: u32 = 524_288;

pub(crate) const AUDIO_BLOCKS_OFFSET: usize = 0x00;
const UNKNOWN_04_OFFSET: usize = 0x04;
const INTERLACE_SAMPLE_SCALE_OFFSET: usize = 0x08;
const INTERLACE_SECTOR_SCALE_OFFSET: usize = 0x0c;
const INTERLACE_BYTE_SCALE_OFFSET: usize = 0x10;
const SHORT_NAME_OFFSET: usize = 0x28;
const UNKNOWN_30_OFFSET: usize = 0x30;
const CHANNELS_OFFSET: usize = 0x31;
const SHORT_NAME_TAIL_OFFSET: usize = 0x32;
pub(crate) const SAMPLE_RATE_OFFSET: usize = 0x34;
const BIT_DEPTH_OFFSET: usize = 0x37;
pub(crate) const SONG_LENGTH_OFFSET: usize = 0x38;
pub(crate) const WRITE_PROTECT_OFFSET: usize = 0x3c;
pub(crate) const TRACK_SLIP_OFFSET: usize = 0x58;
const LONG_NAME_OFFSET: usize = 0x3b8;
const LONG_NAME_LEN: usize = 64;
/// Offset of the long song name in the two-sector song entry.
pub const SONG_LONG_NAME_OFFSET: usize = LONG_NAME_OFFSET;
/// Offset of the obsolete FST 1.0 short song name.
pub const SONG_SHORT_NAME_OFFSET: usize = SHORT_NAME_OFFSET;
pub(crate) const WRITE_PROTECT_BIT: u8 = 0x04;

/// On-disk template for an empty song, copied from the C++ implementation.
const EMPTY_SONG_SECTOR: [u8; SECTOR_SIZE] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x30, 0x00, 0x00, 0x00,
    0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x67, 0x6e, 0x6f, 0x53, 0x6d, 0x61, 0x4e, 0x20,
    0x20, 0x65, 0x18, 0x00, 0x18, 0x44, 0xac, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x00, 0x00, 0xe4, 0x12, 0x04, 0x30, 0xa8, 0x10, 0x00, 0x20,
    0x00, 0x00, 0x00, 0x20, 0x01, 0x00, 0x13, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x41, 0x54, 0x53, 0x20,
    0x20, 0x20, 0x54, 0x52, 0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c, 0x31, 0x30, 0x6d, 0x61,
    0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c, 0x32, 0x30, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00,
    0x4e, 0x63, 0x6f, 0x4c, 0x33, 0x30, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c,
    0x34, 0x30, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c, 0x35, 0x30, 0x6d, 0x61,
    0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c, 0x36, 0x30, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00,
    0x4e, 0x63, 0x6f, 0x4c, 0x37, 0x30, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c,
    0x38, 0x30, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c, 0x39, 0x30, 0x6d, 0x61,
    0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c, 0x30, 0x31, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00,
    0x4e, 0x63, 0x6f, 0x4c, 0x31, 0x31, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c,
    0x32, 0x31, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c, 0x33, 0x31, 0x6d, 0x61,
    0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c, 0x34, 0x31, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00,
    0x4e, 0x63, 0x6f, 0x4c, 0x35, 0x31, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c,
    0x36, 0x31, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c, 0x37, 0x31, 0x6d, 0x61,
    0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c, 0x38, 0x31, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00,
    0x4e, 0x63, 0x6f, 0x4c, 0x39, 0x31, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00, 0x4e, 0x63, 0x6f, 0x4c,
    0x30, 0x32, 0x6d, 0x61, 0x00, 0x00, 0x00, 0x00, 0x63, 0x6e, 0x75, 0x50, 0x20, 0x6e, 0x49, 0x68,
    0x00, 0x00, 0x00, 0x00, 0x63, 0x6e, 0x75, 0x50, 0x74, 0x75, 0x4f, 0x68, 0x00, 0x00, 0x00, 0x00,
    0x74, 0x69, 0x64, 0x45, 0x20, 0x6e, 0x49, 0x20, 0x00, 0x00, 0x00, 0x00, 0x74, 0x69, 0x64, 0x45,
    0x74, 0x75, 0x4f, 0x20, 0x04, 0x04, 0x00, 0x00, 0x78, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Playback sample rate used to interpret track slip values.
pub fn track_slip_rate(sample_rate: u32) -> u32 {
    if sample_rate >= 88_200 {
        sample_rate / 2
    } else {
        sample_rate
    }
}

/// Largest on-disk track slip for `sample_rate`, in samples.
pub fn track_slip_limit(sample_rate: u32) -> i32 {
    let rate = i64::from(track_slip_rate(sample_rate));
    (i64::from(TRACK_SLIP_LIMIT_MS) * rate / 1000) as i32
}

/// Physical metadata slot holding the slip for a logical track.
pub fn physical_track_slot(logical_track: usize, sample_rate: u32) -> Option<usize> {
    if logical_track >= SONG_MAX_TRACKS {
        return None;
    }
    let slot = if sample_rate >= 88_200 {
        logical_track * 2
    } else {
        logical_track
    };
    if slot < SONG_MAX_TRACKS {
        Some(slot)
    } else {
        None
    }
}

/// Parsed song entry metadata (the first two sectors of a seven-sector entry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongEntry {
    /// Number of audio blocks in the song.
    pub audio_blocks: u32,
    /// Unknown field at offset 0x04.
    pub unknown_04: u32,
    /// Samples per interlace block divided by 512.
    pub interlace_sample_scale: u32,
    /// Sectors per interlace block.
    pub interlace_sector_scale: u32,
    /// Bytes per interlace block.
    pub interlace_byte_scale: u32,
    /// Short, obsolete song name.
    pub short_name: [u8; 8],
    /// Two trailing short-name characters used by FST 1.0.
    pub short_name_tail: [u8; 2],
    /// Unknown byte at offset 0x30.
    pub unknown_30: u8,
    /// Number of physical tracks used by the song.
    pub physical_channels: u8,
    /// Sample rate in samples per second.
    pub sample_rate: u32,
    /// Bits per sample as stored (18h or 24 by default).
    pub bit_depth: u8,
    /// Song length in sample pairs ("wamples").
    pub wamples: u32,
    /// Write protect flags; bit 2 marks the song read-only.
    pub write_protect: u8,
    /// Track slip per physical track, in samples.
    pub track_slips: [i32; SONG_MAX_TRACKS],
    /// Locate points, including song start, loop, punch and edit markers.
    pub locate_points: [LocatePoint; LOCATE_POINT_COUNT],
    /// Long song name, null terminated when shorter than 64 bytes.
    pub long_name: [u8; LONG_NAME_LEN],
}

/// Build editable metadata for a new empty song.
pub(crate) fn build_empty_song(
    name: &str,
    sample_rate: u32,
    logical_channels: u32,
) -> Result<[u8; SONG_INFO_BYTES], SectorError> {
    if sample_rate == 0 || sample_rate > 192_000 {
        return Err(SectorError::InvalidMetadata("unsupported sample rate"));
    }
    if logical_channels == 0 || logical_channels > SONG_MAX_TRACKS as u32 {
        return Err(SectorError::InvalidMetadata("unsupported track count"));
    }
    if sample_rate >= 88_200 && logical_channels > 12 {
        return Err(SectorError::InvalidMetadata(
            "high sample rates support at most 12 tracks",
        ));
    }

    let physical_channels = if sample_rate >= 88_200 {
        logical_channels * 2
    } else {
        logical_channels
    };
    let mut buffer = [0u8; SONG_INFO_BYTES];
    buffer[..SECTOR_SIZE].copy_from_slice(&EMPTY_SONG_SECTOR);
    swap_words_in_place(&mut buffer);
    set_names(
        &mut buffer,
        SONG_LONG_NAME_OFFSET,
        SONG_SHORT_NAME_OFFSET,
        name,
    );

    let bit_depth = u32::from(buffer[BIT_DEPTH_OFFSET]);
    let rate_word = sample_rate
        .checked_mul(256)
        .and_then(|rate| rate.checked_add(bit_depth))
        .ok_or(SectorError::InvalidMetadata("sample rate overflows"))?;
    write_u32_be(&mut buffer, SAMPLE_RATE_OFFSET, rate_word);
    buffer[CHANNELS_OFFSET] = physical_channels as u8;
    write_u32_be(
        &mut buffer,
        INTERLACE_SAMPLE_SCALE_OFFSET,
        0x480 / (physical_channels * 3),
    );
    write_u32_be(
        &mut buffer,
        INTERLACE_BYTE_SCALE_OFFSET,
        0x480 / physical_channels,
    );
    write_u32_be(
        &mut buffer,
        INTERLACE_SECTOR_SCALE_OFFSET,
        0x200 * (0x480 / (physical_channels * 3)),
    );
    Ok(buffer)
}

fn write_u32_be(buffer: &mut [u8], offset: usize, value: u32) {
    buffer[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

impl SongEntry {
    /// Number of song "wamples" (wide samples) stored in one audio block.
    ///
    /// A wample is one sample for normal-rate songs and a sample pair for
    /// high-rate songs. The calculation uses physical channels, so high-rate
    /// songs do not over-allocate space.
    pub fn wamples_per_block(&self, audio_block_sectors: u32) -> Result<u32, SectorError> {
        let physical_channels = u32::from(self.physical_channels);
        if physical_channels == 0 || physical_channels > SONG_MAX_TRACKS as u32 {
            return Err(SectorError::InvalidMetadata(
                "physical channel count is out of range",
            ));
        }
        let bytes_per_sample = self.bit_depth_value() / 8;
        if bytes_per_sample == 0 {
            return Err(SectorError::InvalidMetadata("bit depth is zero"));
        }
        let block_bytes = u64::from(audio_block_sectors)
            .checked_mul(SECTOR_SIZE as u64)
            .ok_or(SectorError::InvalidMetadata("audio block size overflows"))?;
        let samples = block_bytes / u64::from(bytes_per_sample) / u64::from(physical_channels);
        if samples == 0 {
            return Err(SectorError::InvalidMetadata(
                "audio block is too small for the song format",
            ));
        }
        u32::try_from(samples)
            .map_err(|_| SectorError::InvalidMetadata("audio block has too many samples"))
    }

    /// Number of audio blocks required to store `wamples` wide samples.
    pub fn required_audio_blocks(
        &self,
        wamples: u32,
        audio_block_sectors: u32,
    ) -> Result<u32, SectorError> {
        if wamples == 0 {
            return Ok(0);
        }
        let wamples_per_block = self.wamples_per_block(audio_block_sectors)?;
        let blocks = u64::from(wamples).div_ceil(u64::from(wamples_per_block));
        if blocks > u64::from(MAX_AUDIO_BLOCKS) {
            return Err(SectorError::InvalidMetadata(
                "song requires more than the maximum supported audio blocks",
            ));
        }
        u32::try_from(blocks).map_err(|_| SectorError::InvalidMetadata("song length overflows"))
    }
}

impl SongEntry {
    /// Parse an editable (word-swapped) two-sector song metadata block.
    pub fn parse(buffer: &[u8; SONG_INFO_BYTES]) -> Self {
        let mut short_name = [0u8; 8];
        short_name.copy_from_slice(&buffer[SHORT_NAME_OFFSET..SHORT_NAME_OFFSET + 8]);

        let mut long_name = [0u8; LONG_NAME_LEN];
        long_name.copy_from_slice(&buffer[LONG_NAME_OFFSET..LONG_NAME_OFFSET + LONG_NAME_LEN]);

        let mut track_slips = [0i32; SONG_MAX_TRACKS];
        for (index, slot) in track_slips.iter_mut().enumerate() {
            *slot = read_i32_be(buffer, TRACK_SLIP_OFFSET + index * 4);
        }

        Self {
            audio_blocks: read_u32_be(buffer, AUDIO_BLOCKS_OFFSET),
            unknown_04: read_u32_be(buffer, UNKNOWN_04_OFFSET),
            interlace_sample_scale: read_u32_be(buffer, INTERLACE_SAMPLE_SCALE_OFFSET),
            interlace_sector_scale: read_u32_be(buffer, INTERLACE_SECTOR_SCALE_OFFSET),
            interlace_byte_scale: read_u32_be(buffer, INTERLACE_BYTE_SCALE_OFFSET),
            short_name,
            short_name_tail: [
                buffer[SHORT_NAME_TAIL_OFFSET],
                buffer[SHORT_NAME_TAIL_OFFSET + 1],
            ],
            unknown_30: buffer[UNKNOWN_30_OFFSET],
            physical_channels: buffer[CHANNELS_OFFSET].min(24),
            sample_rate: read_u32_be(buffer, SAMPLE_RATE_OFFSET) >> 8,
            bit_depth: buffer[BIT_DEPTH_OFFSET],
            wamples: read_u32_be(buffer, SONG_LENGTH_OFFSET),
            write_protect: buffer[WRITE_PROTECT_OFFSET],
            track_slips,
            locate_points: parse_locate_points(buffer),
            long_name,
        }
    }

    /// Read and parse a song entry from an editable source.
    pub fn read(source: &mut impl SectorSource, start_sector: u32) -> Result<Self, SectorError> {
        let mut buffer = [0u8; SONG_INFO_BYTES];
        source.read_sectors(start_sector as u64, &mut buffer)?;
        Ok(Self::parse(&buffer))
    }

    /// Long song name as a lossy UTF-8 string.
    pub fn long_name(&self) -> String {
        name_to_string(&self.long_name)
    }

    /// Short, obsolete song name as a lossy UTF-8 string.
    pub fn short_name(&self) -> String {
        legacy_name(&self.short_name, &self.short_name_tail)
    }

    /// Long song name, falling back to the short name when empty.
    pub fn name(&self) -> String {
        let long = self.long_name();
        if long.is_empty() {
            self.short_name()
        } else {
            long
        }
    }

    pub fn is_write_protected(&self) -> bool {
        self.write_protect & WRITE_PROTECT_BIT != 0
    }

    /// Bit depth, defaulting to 24 when the stored value is unrecognised.
    pub fn bit_depth_value(&self) -> u32 {
        match self.bit_depth {
            16 | 24 | 32 => self.bit_depth as u32,
            _ => 24,
        }
    }

    /// Logical tracks, halving physical tracks for high sample rates.
    pub fn logical_channels(&self) -> u32 {
        if self.sample_rate >= 88_200 {
            u32::from(self.physical_channels) / 2
        } else {
            u32::from(self.physical_channels)
        }
    }

    /// Track slip for logical track `index`, in samples.
    pub fn track_slip(&self, index: usize) -> i32 {
        let Some(slot) = physical_track_slot(index, self.sample_rate) else {
            return 0;
        };
        match self.track_slips.get(slot) {
            Some(slip) => *slip,
            None => 0,
        }
    }

    /// Locate point at `index`, or `None` when out of range.
    pub fn locate_point(&self, index: usize) -> Option<&LocatePoint> {
        self.locate_points.get(index)
    }

    /// Playback rate after accounting for interleaved high-sample-rate tracks.
    pub fn effective_sample_rate(&self) -> u32 {
        let logical = self.logical_channels();
        if logical == 0 {
            return 0;
        }
        let multiplier = (u32::from(self.physical_channels) / logical).max(1);
        let mut rate = self.sample_rate / multiplier;
        if rate >= 88_200 {
            rate >>= 1;
        }
        rate
    }

    /// Song length formatted as `HH:MM:SS.FF` at `frames_per_second`.
    pub fn duration_string(&self, frames_per_second: u32) -> String {
        self.duration_string_at(self.wamples, frames_per_second)
    }

    /// Offset within the song formatted as `HH:MM:SS.FF`.
    pub fn duration_string_at(&self, wamples: u32, frames_per_second: u32) -> String {
        let rate = self.effective_sample_rate();
        if rate == 0 {
            return "00:00:00.00".to_owned();
        }
        let total_seconds = wamples / rate;
        let frames = u64::from(frames_per_second) * u64::from(wamples % rate) / u64::from(rate);
        let hours = total_seconds / 3600;
        let minutes = (total_seconds % 3600) / 60;
        let seconds = total_seconds % 60;
        format!("{hours:02}:{minutes:02}:{seconds:02}.{frames:02}")
    }
}
