use std::time::{Duration, Instant};

use crate::catalog::DriveCatalog;
use crate::error::SectorError;
use crate::fst::{Superblock, WordSwapSource};
use crate::sector::{SECTOR_SIZE, SectorSource, check_range};
use crate::{OpenMode, open_sector_source};

/// Bounded duration used for the mount-time sustained-write test.
pub const SPEED_TEST_WINDOW: Duration = Duration::from_millis(250);

const CHUNK_SECTORS: u64 = 128;
const BYTES_PER_SAMPLE: u64 = 3;
const HIGH_RATE_THRESHOLD: u32 = 88_200;
const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// Result of a mount-time write-speed probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountSpeedResult {
    /// Measured sustained write throughput in bytes per second.
    pub measured_bytes_per_second: u64,
    /// Capture throughput required by the current song settings.
    pub required_bytes_per_second: u64,
    /// First sector of the scratch undo area used by the probe.
    pub undo_start_sector: u64,
    /// Number of scratch sectors available to the probe.
    pub undo_sectors: u64,
}

impl MountSpeedResult {
    /// Whether the measured throughput can sustain the required capture rate.
    pub fn sufficient(&self) -> bool {
        self.measured_bytes_per_second > 0
            && self.measured_bytes_per_second >= self.required_bytes_per_second
    }
}

/// Return the `[start, sectors)` range of the scratch undo area.
pub fn undo_area_range(superblock: &Superblock) -> Result<(u64, u64), SectorError> {
    let undo_sectors = u64::from(superblock.undo_buffer_audio_blocks)
        .checked_mul(u64::from(superblock.audio_block_sectors))
        .ok_or(SectorError::InvalidMetadata("undo area size overflows"))?;
    if undo_sectors == 0 {
        return Err(SectorError::InvalidMetadata("undo area is empty"));
    }
    let start = u64::from(superblock.data_area_sector)
        .checked_sub(undo_sectors)
        .ok_or(SectorError::InvalidMetadata(
            "undo area precedes FST metadata",
        ))?;
    if start == 0 {
        return Err(SectorError::InvalidMetadata(
            "undo area overlaps system sectors",
        ));
    }
    Ok((start, undo_sectors))
}

/// Required sustained write rate for a song's capture settings.
pub fn required_capture_bytes_per_second(rate: u32, logical_tracks: usize) -> u64 {
    if rate == 0 || logical_tracks == 0 {
        return 0;
    }
    let tracks = u64::try_from(logical_tracks).unwrap_or(u64::MAX);
    let chanmult = if rate >= HIGH_RATE_THRESHOLD { 2 } else { 1 };
    u64::from(rate)
        .saturating_mul(tracks)
        .saturating_mul(chanmult)
        .saturating_mul(BYTES_PER_SAMPLE)
}

/// Measure sustained write throughput inside a bounded scratch sector range.
pub fn measure_mount_write_speed(
    source: &mut impl SectorSource,
    start: u64,
    sectors: u64,
    window: Duration,
) -> Result<u64, SectorError> {
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }
    check_range(start, sectors, source.sector_count())?;
    let chunk = CHUNK_SECTORS.min(sectors);
    let buffer = vec![0xa5; (chunk as usize) * SECTOR_SIZE];
    let end = start + sectors;
    let mut cursor = start;
    let mut written_sectors = 0u64;
    let started = Instant::now();
    loop {
        if cursor >= end {
            cursor = start;
        }
        let available = end - cursor;
        let count = chunk.min(available);
        let length = (count as usize) * SECTOR_SIZE;
        let written = source.write_sectors(cursor, &buffer[..length])?;
        if written == 0 || written > length / SECTOR_SIZE {
            return Err(SectorError::InvalidMetadata("short speed-test write"));
        }
        written_sectors += written as u64;
        cursor += written as u64;
        if started.elapsed() >= window {
            break;
        }
    }
    let elapsed = started.elapsed().as_nanos();
    if elapsed == 0 {
        return Err(SectorError::InvalidMetadata(
            "speed-test window has no duration",
        ));
    }
    let bytes = u128::from(written_sectors) * SECTOR_SIZE as u128 * NANOS_PER_SECOND;
    Ok(u64::try_from(bytes / elapsed).unwrap_or(u64::MAX))
}

/// Run the mount-time write probe against a normal read/write drive catalog.
pub fn measure_catalog_write_speed(catalog: &DriveCatalog) -> Result<u64, SectorError> {
    if catalog.path.as_os_str().is_empty() {
        return Err(SectorError::Unsupported("no drive selected"));
    }
    if catalog.header_path.is_some() || catalog.forced {
        return Err(SectorError::ReadOnly);
    }
    let source = open_sector_source(&catalog.path, OpenMode::ReadWrite)?;
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst)?;
    let (start, sectors) = undo_area_range(&superblock)?;
    measure_mount_write_speed(&mut fst, start, sectors, SPEED_TEST_WINDOW)
}
