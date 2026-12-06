use std::time::{Duration, Instant};

use crate::catalog::DriveCatalog;
use crate::error::SectorError;
use crate::fst::{Superblock, WordSwapSource};
use crate::sector::{SECTOR_SIZE, SectorSource, check_range};
use crate::{OpenMode, open_sector_source};

/// Bounded duration used for the mount-time sustained-write test.
///
/// The probe must write long enough to drain operating-system and drive write
/// caches, but short enough that opening an image stays tolerable.
pub const SPEED_TEST_WINDOW: Duration = Duration::from_secs(10);

/// Bucket size used to find the worst sustained slice inside the test window.
pub(crate) const SPEED_TEST_BUCKET: Duration = Duration::from_millis(250);

/// How often the probe forces cached writes out to the medium.
pub(crate) const SPEED_TEST_SYNC_INTERVAL: Duration = Duration::from_millis(250);

/// How often progress is reported even when the percentage has not changed.
///
/// This keeps a UI event loop responsive during long sync stalls.
pub(crate) const SPEED_TEST_PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

/// Headroom numerator required above the raw capture rate (5/4 = 1.25x).
pub const SPEED_TEST_HEADROOM_NUMERATOR: u64 = 5;

/// Headroom denominator required above the raw capture rate.
pub const SPEED_TEST_HEADROOM_DENOMINATOR: u64 = 4;

const CHUNK_SECTORS: u64 = 128;
const BYTES_PER_SAMPLE: u64 = 3;
const HIGH_RATE_THRESHOLD: u32 = 88_200;
const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// Result of a mount-time write-speed probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountSpeedResult {
    /// Conservative throughput used for the recording gate.
    ///
    /// This is the lower of the whole-window average and the worst completed
    /// slice, so a burst followed by a stall cannot look fast.
    pub measured_bytes_per_second: u64,
    /// Average throughput over the whole probe window, including sync stalls.
    pub sustained_bytes_per_second: u64,
    /// Slowest completed slice inside the probe window.
    pub worst_window_bytes_per_second: u64,
    /// Longest single write or sync call observed during the probe.
    pub max_stall: Duration,
    /// Capture throughput required by the current song settings.
    pub required_bytes_per_second: u64,
    /// First sector of the scratch undo area used by the probe.
    pub undo_start_sector: u64,
    /// Number of scratch sectors available to the probe.
    pub undo_sectors: u64,
}

impl MountSpeedResult {
    /// Attach the capture rate this result should be compared against.
    pub fn with_required(mut self, required_bytes_per_second: u64) -> Self {
        self.required_bytes_per_second = required_bytes_per_second;
        self
    }

    /// Whether the measured throughput can sustain the required capture rate.
    pub fn sufficient(&self) -> bool {
        self.measured_bytes_per_second > 0
            && self.measured_bytes_per_second >= self.required_bytes_per_second
    }
}

/// Internal probe tuning, exposed so tests can run without multi-second waits.
#[derive(Debug, Clone, Copy)]
pub struct SpeedProbeOptions {
    pub window: Duration,
    pub bucket: Duration,
    pub sync_interval: Duration,
    pub progress_interval: Duration,
}

impl Default for SpeedProbeOptions {
    fn default() -> Self {
        Self {
            window: SPEED_TEST_WINDOW,
            bucket: SPEED_TEST_BUCKET,
            sync_interval: SPEED_TEST_SYNC_INTERVAL,
            progress_interval: SPEED_TEST_PROGRESS_INTERVAL,
        }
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

/// Derate a measured rate so recording has headroom for metadata and load.
pub fn apply_speed_headroom(bytes_per_second: u64) -> u64 {
    bytes_per_second.saturating_mul(SPEED_TEST_HEADROOM_DENOMINATOR) / SPEED_TEST_HEADROOM_NUMERATOR
}

/// Measure sustained write throughput inside a bounded scratch sector range.
pub fn measure_mount_write_speed(
    source: &mut impl SectorSource,
    start: u64,
    sectors: u64,
    window: Duration,
) -> Result<MountSpeedResult, SectorError> {
    let mut no_progress = |_percent: u8| {};
    let options = SpeedProbeOptions {
        window,
        ..SpeedProbeOptions::default()
    };
    measure_mount_write_speed_with_options(source, start, sectors, options, &mut no_progress)
}

pub(crate) fn measure_mount_write_speed_with_options(
    source: &mut impl SectorSource,
    start: u64,
    sectors: u64,
    options: SpeedProbeOptions,
    progress: &mut dyn FnMut(u8),
) -> Result<MountSpeedResult, SectorError> {
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }
    if options.window.is_zero() {
        return Err(SectorError::InvalidMetadata(
            "speed-test window has no duration",
        ));
    }
    check_range(start, sectors, source.sector_count())?;
    let chunk = CHUNK_SECTORS.min(sectors);
    let buffer = vec![0xa5; (chunk as usize) * SECTOR_SIZE];
    let end = start + sectors;
    let mut cursor = start;
    let mut written_sectors = 0u64;
    let started = Instant::now();
    let mut last_sync = started;
    let mut bucket_start = started;
    let mut bucket_bytes = 0u64;
    let mut worst_window = u64::MAX;
    let mut max_stall = Duration::ZERO;
    let mut reported_percent = 0u8;
    let mut last_progress = started;
    progress(0);
    loop {
        if started.elapsed() >= options.window {
            break;
        }
        if cursor >= end {
            cursor = start;
        }
        let available = end - cursor;
        let count = chunk.min(available);
        let length = (count as usize) * SECTOR_SIZE;
        let write_started = Instant::now();
        let written = source.write_sectors(cursor, &buffer[..length])?;
        max_stall = max_stall.max(write_started.elapsed());
        if written == 0 || written > length / SECTOR_SIZE {
            return Err(SectorError::InvalidMetadata("short speed-test write"));
        }
        written_sectors += written as u64;
        cursor += written as u64;
        bucket_bytes += (written as u64) * SECTOR_SIZE as u64;

        if last_sync.elapsed() >= options.sync_interval {
            let sync_started = Instant::now();
            source.sync()?;
            max_stall = max_stall.max(sync_started.elapsed());
            last_sync = Instant::now();
        }

        let now = Instant::now();
        if now.duration_since(bucket_start) >= options.bucket {
            let bucket_elapsed = now.duration_since(bucket_start);
            worst_window = worst_window.min(bytes_per_second(bucket_bytes, bucket_elapsed));
            bucket_start = now;
            bucket_bytes = 0;
        }

        let percent = mount_progress_percent(started.elapsed(), options.window);
        if percent > reported_percent || last_progress.elapsed() >= options.progress_interval {
            reported_percent = reported_percent.max(percent);
            last_progress = Instant::now();
            progress(percent);
        }
    }

    let sync_started = Instant::now();
    source.sync()?;
    max_stall = max_stall.max(sync_started.elapsed());

    let elapsed = started.elapsed();
    if elapsed.is_zero() {
        return Err(SectorError::InvalidMetadata(
            "speed-test window has no duration",
        ));
    }
    let bytes = u128::from(written_sectors) * SECTOR_SIZE as u128;
    let sustained = bytes_per_second_u128(bytes, elapsed);
    let worst = if worst_window == u64::MAX {
        sustained
    } else {
        worst_window
    };
    progress(100);
    Ok(MountSpeedResult {
        measured_bytes_per_second: sustained.min(worst),
        sustained_bytes_per_second: sustained,
        worst_window_bytes_per_second: worst,
        max_stall,
        required_bytes_per_second: 0,
        undo_start_sector: start,
        undo_sectors: sectors,
    })
}

/// Map elapsed probe time to a `0..=99` progress percentage.
///
/// The probe window is fixed, so a caller can drive a smooth progress display
/// from wall-clock time instead of waiting for a blocking write or sync to
/// return. `100` is reported only once the probe has actually finished.
pub fn mount_progress_percent(elapsed: Duration, window: Duration) -> u8 {
    if window.is_zero() {
        return 0;
    }
    let percent = elapsed.as_nanos().saturating_mul(100) / window.as_nanos();
    u8::try_from(percent.min(99)).unwrap_or(99)
}

fn bytes_per_second(bytes: u64, elapsed: Duration) -> u64 {
    bytes_per_second_u128(u128::from(bytes), elapsed)
}

fn bytes_per_second_u128(bytes: u128, elapsed: Duration) -> u64 {
    let nanos = elapsed.as_nanos();
    if nanos == 0 {
        return u64::MAX;
    }
    u64::try_from(bytes.saturating_mul(NANOS_PER_SECOND) / nanos).unwrap_or(u64::MAX)
}

/// Run the mount-time write probe against a normal read/write drive catalog.
///
/// The returned rate includes the configured safety headroom, so callers can
/// compare it directly with the raw capture rate.
pub fn measure_catalog_write_speed(catalog: &DriveCatalog) -> Result<u64, SectorError> {
    let mut no_progress = |_percent: u8| {};
    measure_catalog_write_speed_with_options(
        catalog,
        SpeedProbeOptions::default(),
        &mut no_progress,
    )
}

/// Like [`measure_catalog_write_speed`], reporting progress from 0 to 100.
pub fn measure_catalog_write_speed_with_progress(
    catalog: &DriveCatalog,
    progress: &mut dyn FnMut(u8),
) -> Result<u64, SectorError> {
    measure_catalog_write_speed_with_options(catalog, SpeedProbeOptions::default(), progress)
}

pub(crate) fn measure_catalog_write_speed_with_options(
    catalog: &DriveCatalog,
    options: SpeedProbeOptions,
    progress: &mut dyn FnMut(u8),
) -> Result<u64, SectorError> {
    let result = catalog_write_speed(catalog, options, progress)?;
    Ok(apply_speed_headroom(result.measured_bytes_per_second))
}

pub fn measure_catalog_write_speed_detailed(
    catalog: &DriveCatalog,
    options: SpeedProbeOptions,
    progress: &mut dyn FnMut(u8),
) -> Result<MountSpeedResult, SectorError> {
    catalog_write_speed(catalog, options, progress)
}

fn catalog_write_speed(
    catalog: &DriveCatalog,
    options: SpeedProbeOptions,
    progress: &mut dyn FnMut(u8),
) -> Result<MountSpeedResult, SectorError> {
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
    measure_mount_write_speed_with_options(&mut fst, start, sectors, options, progress)
}

#[cfg(test)]
mod tests;
