//! Creating and formatting HD24 file systems.
//!
//! The functions here write the minimum set of metadata sectors needed for a
//! valid ADAT FST volume. They never touch the audio data area, so formatting a
//! "smart" drive image leaves it sparse and therefore small until audio is
//! actually recorded.

use std::path::Path;

use crate::error::SectorError;
use crate::fst::checksum::finalize_metadata_block_at;
use crate::fst::commit::commit_sectors;
use crate::fst::{SUPERBLOCK_MAGIC, SUPERBLOCK_SIGNATURE, swap_words_in_place};
use crate::sector::{SECTOR_SIZE, SectorSource};
use crate::smart::SmartSectorSource;

/// Size of one audio block in sectors.
pub const AUDIO_BLOCK_SECTORS: u32 = 0x480;
/// Number of audio blocks reserved for the undo buffer.
pub const UNDO_BUFFER_AUDIO_BLOCKS: u32 = 0x41f;
/// First sector of the audio data area.
pub const DATA_AREA_SECTOR: u32 = 0x0013_97f6;
/// Number of sectors occupied by the undo buffer.
pub const UNDO_AREA_SECTORS: u32 = UNDO_BUFFER_AUDIO_BLOCKS * AUDIO_BLOCK_SECTORS;
/// Gap between the start of the data area and the reserved tail.
pub const PRE_DATA_GAP: u32 = DATA_AREA_SECTOR - UNDO_AREA_SECTORS;
/// First sector of the song-entry usage table.
pub const SONG_USAGE_START_SECTOR: u32 = 2;
/// Number of sectors in the song-entry usage table.
pub const SONG_USAGE_SECTORS: u32 = 3;
/// First sector of the drive usage table.
pub const DRIVE_USAGE_START_SECTOR: u32 = 5;
/// Number of sectors in the drive usage table.
pub const DRIVE_USAGE_SECTORS: u32 = 15;
/// First sector of the project info area.
pub const FIRST_PROJECT_SECTOR: u32 = 0x14;
/// Maximum number of projects supported by the format.
pub const MAX_PROJECTS: u32 = 99;
/// Maximum number of songs per project supported by the format.
pub const MAX_SONGS_PER_PROJECT: u32 = 99;
/// First sector of the song entry area.
pub const FIRST_SONG_SECTOR: u32 = 0x77;
/// Metadata sectors per song entry, excluding its allocation table.
pub const SONG_ENTRY_SECTORS: u32 = 2;
/// Allocation-table sectors per song entry.
pub const SONG_ALLOC_SECTORS: u32 = 5;
/// Distance in sectors between consecutive song entries.
pub const SECTORS_PER_SONG: u32 = 7;

/// Smallest addressable last sector that can hold a single audio block.
pub const MIN_LAST_SECTOR: u32 = 0x14a8eb;
/// Smallest total sector count accepted by [`geometry_for`].
pub const MIN_TOTAL_SECTORS: u32 = MIN_LAST_SECTOR + 1;

/// Offset subtracted from the last sector to obtain the allocatable sectors.
///
/// This matches the original formatter: the first data sector plus the undo
/// buffer and a small reserved tail are not allocatable.
const ALLOCATABLE_OFFSET: u32 = 0x14a46b;

/// Number of cluster bits represented by the drive usage table.
///
/// The final eight bytes hold the sector signature and checksum, so they are
/// excluded. This matches the original formatter.
const DRIVE_USAGE_CLUSTER_BITS: u32 = ((DRIVE_USAGE_SECTORS * SECTOR_SIZE as u32) - 8) * 8;

/// Parameters describing a file system to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatParams {
    /// Total number of 512-byte sectors in the virtual drive.
    pub total_sectors: u32,
    /// Volume name stored in the drive info block.
    pub volume_name: String,
    /// Name of the initial project.
    pub project_name: String,
}

impl FormatParams {
    /// Create parameters with the default volume and project names.
    pub fn new(total_sectors: u32) -> Self {
        Self {
            total_sectors,
            volume_name: "Drive Name".to_owned(),
            project_name: "Proj Name".to_owned(),
        }
    }
}

/// Parse a human-readable drive size such as `40G` or `40GiB` into bytes.
pub fn parse_size_bytes(input: &str) -> Result<u64, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("size is empty".to_owned());
    }
    let digits_end = input
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(input.len());
    if digits_end == 0 {
        return Err(format!("invalid size: {input}"));
    }
    let value: u64 = input[..digits_end]
        .parse()
        .map_err(|_| format!("invalid size: {input}"))?;
    let suffix = input[digits_end..].trim().to_ascii_lowercase();
    let multiplier = match suffix.as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024u64.pow(2),
        "g" | "gb" | "gib" => 1024u64.pow(3),
        "t" | "tb" | "tib" => 1024u64.pow(4),
        _ => return Err(format!("unknown size suffix: {suffix}")),
    };
    value
        .checked_mul(multiplier)
        .ok_or_else(|| format!("size is too large: {input}"))
}

/// Parse a human-readable drive size into 512-byte sectors, rounding up.
pub fn sectors_for_size(input: &str) -> Result<u32, String> {
    let bytes = parse_size_bytes(input)?;
    let sectors = bytes.div_ceil(SECTOR_SIZE as u64);
    u32::try_from(sectors).map_err(|_| "virtual drive size exceeds 2 TiB".to_owned())
}

/// File system geometry derived from a requested virtual drive size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatGeometry {
    /// Total number of sectors in the virtual drive.
    pub total_sectors: u32,
    /// Highest addressable sector number.
    pub last_sector: u32,
    /// Number of sectors available for audio allocation.
    pub allocatable_sectors: u32,
    /// Audio blocks per allocation cluster.
    pub audio_blocks_per_cluster: u32,
    /// Number of allocation words stored in the superblock.
    pub allocation_words: u32,
    /// Number of clusters initially marked free.
    pub free_clusters: u32,
}

/// Derive the on-disk geometry for `total_sectors`.
///
/// Returns an error when the requested size cannot hold at least one audio
/// block, matching the original formatter's minimum drive size.
pub fn geometry_for(total_sectors: u32) -> Result<FormatGeometry, SectorError> {
    if total_sectors == 0 {
        return Err(SectorError::InvalidMetadata("drive size is zero"));
    }
    let last_sector = total_sectors - 1;
    if last_sector < MIN_LAST_SECTOR {
        return Err(SectorError::InvalidMetadata(
            "drive is smaller than the minimum HD24 drive size",
        ));
    }

    let allocatable_sectors = last_sector - ALLOCATABLE_OFFSET;
    let audio_blocks = allocatable_sectors / AUDIO_BLOCK_SECTORS;
    if audio_blocks == 0 {
        return Err(SectorError::InvalidMetadata(
            "drive cannot hold a single audio block",
        ));
    }

    let audio_blocks_per_cluster = audio_blocks.div_ceil(DRIVE_USAGE_CLUSTER_BITS).max(1);
    let allocation_words = audio_blocks.div_ceil(32 * audio_blocks_per_cluster);
    let free_clusters = audio_blocks / audio_blocks_per_cluster;

    Ok(FormatGeometry {
        total_sectors,
        last_sector,
        allocatable_sectors,
        audio_blocks_per_cluster,
        allocation_words,
        free_clusters,
    })
}

/// Format an already writable sector source as a fresh HD24 file system.
///
/// Only the metadata sectors are written; the audio data area is left
/// untouched. Sources opened read-only are rejected. Callers decide whether a
/// physical drive may be formatted; `image::format_image` limits formatting to
/// files.
pub fn format_hd24(
    source: &mut impl SectorSource,
    params: &FormatParams,
) -> Result<FormatGeometry, SectorError> {
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }
    if source.sector_count() < u64::from(params.total_sectors) {
        return Err(SectorError::OutOfRange {
            start: 0,
            count: u64::from(params.total_sectors),
            capacity: source.sector_count(),
        });
    }

    let geometry = geometry_for(params.total_sectors)?;

    let mut superblock = build_superblock(&geometry);
    write_editable_block(source, 0, &mut superblock, 0)?;

    let mut song_usage = build_song_usage();
    write_editable_block(
        source,
        u64::from(SONG_USAGE_START_SECTOR),
        &mut song_usage,
        SONG_USAGE_START_SECTOR,
    )?;

    let mut drive_usage = build_drive_usage(geometry.free_clusters);
    write_editable_block(
        source,
        u64::from(DRIVE_USAGE_START_SECTOR),
        &mut drive_usage,
        DRIVE_USAGE_START_SECTOR,
    )?;

    // Write the project before the drive info that points at it, so a partial
    // format never exposes a project pointer to unwritten metadata.
    let mut project = build_project(&params.project_name);
    write_editable_block(
        source,
        u64::from(FIRST_PROJECT_SECTOR),
        &mut project,
        FIRST_PROJECT_SECTOR,
    )?;

    let mut drive_info = build_drive_info(&params.volume_name);
    write_editable_block(source, 1, &mut drive_info, 1)?;

    commit_sectors(
        source,
        &[
            0,
            1,
            SONG_USAGE_START_SECTOR,
            DRIVE_USAGE_START_SECTOR,
            FIRST_PROJECT_SECTOR,
        ],
        false,
    )?;

    Ok(geometry)
}

/// Create a new smart drive image and format it as an HD24 file system.
///
/// The virtual drive is `params.total_sectors` sectors long, but the file only
/// grows as clusters are written. Formatting writes metadata inside the first
/// cluster, so the image stays small until audio is recorded.
///
/// When `overwrite` is `false`, an existing file is left untouched and
/// [`SectorError::AlreadyExists`] is returned.
pub fn create_smart_hd24_image(
    path: impl AsRef<Path>,
    params: &FormatParams,
    overwrite: bool,
) -> Result<FormatGeometry, SectorError> {
    let path = path.as_ref();
    if !overwrite && path.exists() {
        return Err(SectorError::AlreadyExists);
    }

    geometry_for(params.total_sectors)?;
    let mut source = SmartSectorSource::create(path, params.total_sectors)?;
    format_hd24(&mut source, params)
}

fn build_superblock(geometry: &FormatGeometry) -> [u8; SECTOR_SIZE] {
    let mut buffer = [0u8; SECTOR_SIZE];
    buffer[0..8].copy_from_slice(SUPERBLOCK_MAGIC);
    buffer[8..12].copy_from_slice(b"110 ");
    buffer[12..16].copy_from_slice(&SUPERBLOCK_SIGNATURE);

    write_u32(&mut buffer, 0x10, AUDIO_BLOCK_SECTORS);
    write_u32(&mut buffer, 0x14, geometry.audio_blocks_per_cluster);
    write_u32(&mut buffer, 0x28, 1);
    write_u32(&mut buffer, 0x2c, 1);
    write_u32(&mut buffer, 0x30, SONG_USAGE_START_SECTOR);
    write_u32(&mut buffer, 0x34, SONG_USAGE_SECTORS);
    write_u32(&mut buffer, 0x38, DRIVE_USAGE_START_SECTOR);
    write_u32(&mut buffer, 0x3c, DRIVE_USAGE_SECTORS);
    write_u32(&mut buffer, 0x40, geometry.allocation_words);
    write_u32(&mut buffer, 0x44, geometry.free_clusters);
    write_u32(&mut buffer, 0x48, FIRST_PROJECT_SECTOR);
    write_u32(&mut buffer, 0x4c, 1);
    write_u32(&mut buffer, 0x50, MAX_PROJECTS);
    write_u32(&mut buffer, 0x54, MAX_SONGS_PER_PROJECT);
    write_u32(&mut buffer, 0x58, FIRST_SONG_SECTOR);
    write_u32(&mut buffer, 0x5c, SONG_ENTRY_SECTORS);
    write_u32(&mut buffer, 0x60, SONG_ALLOC_SECTORS);
    write_u32(&mut buffer, 0x64, SECTORS_PER_SONG);
    write_u32(&mut buffer, 0x68, 0);
    write_u32(&mut buffer, 0x6c, MAX_PROJECTS * MAX_SONGS_PER_PROJECT);
    write_u32(&mut buffer, 0x70, PRE_DATA_GAP);
    write_u32(&mut buffer, 0x74, UNDO_AREA_SECTORS);
    write_u32(&mut buffer, 0x78, UNDO_BUFFER_AUDIO_BLOCKS);
    write_u32(&mut buffer, 0x7c, DATA_AREA_SECTOR);
    write_u32(&mut buffer, 0x80, geometry.allocatable_sectors);
    write_u32(&mut buffer, 0x84, geometry.last_sector);
    buffer
}

fn build_drive_info(volume_name: &str) -> [u8; SECTOR_SIZE] {
    let mut buffer = [0u8; SECTOR_SIZE];
    set_names(&mut buffer, 0x1b8, 0, volume_name);
    write_u32(&mut buffer, 0x0c, 1);
    write_u32(&mut buffer, 0x10, FIRST_PROJECT_SECTOR);
    write_u32(&mut buffer, 0x20, FIRST_PROJECT_SECTOR);
    buffer
}

fn build_project(project_name: &str) -> [u8; SECTOR_SIZE] {
    let mut buffer = [0u8; SECTOR_SIZE];
    set_names(&mut buffer, 0x1b8, 0, project_name);
    buffer
}

fn build_song_usage() -> Vec<u8> {
    let length = SONG_USAGE_SECTORS as usize * SECTOR_SIZE;
    let mut buffer = vec![0xffu8; length];
    let free_entries = MAX_PROJECTS * MAX_SONGS_PER_PROJECT;
    for index in 0..free_entries as usize {
        clear_bit(&mut buffer, index);
    }
    buffer
}

fn build_drive_usage(free_clusters: u32) -> Vec<u8> {
    let length = DRIVE_USAGE_SECTORS as usize * SECTOR_SIZE;
    let mut buffer = vec![0xffu8; length];
    for index in 0..free_clusters as usize {
        clear_bit(&mut buffer, index);
    }
    buffer
}

/// Write a long name and the obsolete FST 1.0 short name into a metadata block.
pub(crate) fn set_names(buffer: &mut [u8], long_offset: usize, short_offset: usize, name: &str) {
    let bytes = name.as_bytes();
    let long_len = bytes.len().min(64);
    buffer[long_offset..long_offset + long_len].copy_from_slice(&bytes[..long_len]);
    if long_len < 64 {
        buffer[long_offset + long_len] = 0;
    }

    for logical in 0..10 {
        let value = if logical < bytes.len() {
            bytes[logical]
        } else if logical == bytes.len() {
            0
        } else {
            b' '
        };
        let offset = if logical < 8 {
            short_offset + logical
        } else {
            short_offset + logical + 2
        };
        buffer[offset] = value;
    }
}

fn clear_bit(buffer: &mut [u8], index: usize) {
    let start = (index / 32) * 4;
    let Some(bytes) = buffer.get_mut(start..start + 4) else {
        return;
    };
    let mut word = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    word &= !(1u32 << (index % 32));
    bytes.copy_from_slice(&word.to_be_bytes());
}

/// Finalize an editable metadata block and write it to the source.
fn write_editable_block(
    source: &mut impl SectorSource,
    start_sector: u64,
    buffer: &mut [u8],
    checksum_start_sector: u32,
) -> Result<(), SectorError> {
    finalize_metadata_block(buffer, checksum_start_sector)?;
    swap_words_in_place(buffer);
    source.write_sectors(start_sector, buffer)?;
    Ok(())
}

/// Store the sector signature and checksum in a block's trailing eight bytes.
///
/// The buffer is in editable (word-swapped) representation. The checksum is the
/// final 32-bit word and makes the sum of all big-endian words zero, matching
/// the ADAT FST usage tables.
pub(crate) fn finalize_metadata_block(
    buffer: &mut [u8],
    start_sector: u32,
) -> Result<(), SectorError> {
    finalize_metadata_block_at(buffer, 0, start_sector)
}

fn write_u32(buffer: &mut [u8], offset: usize, value: u32) {
    buffer[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}
