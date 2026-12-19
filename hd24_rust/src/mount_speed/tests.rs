use super::{
    MountSpeedResult, SPEED_TEST_PROGRESS_INTERVAL, SpeedProbeOptions, apply_speed_headroom,
    measure_catalog_write_speed, measure_catalog_write_speed_detailed,
    measure_catalog_write_speed_with_options, measure_mount_write_speed,
    measure_mount_write_speed_with_options, mount_progress_percent,
    required_capture_bytes_per_second, undo_area_range,
};
use crate::OpenMode;
use crate::SectorError;
use crate::catalog::{CatalogOpenOptions, DriveCatalog};
use crate::format::{FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image};
use crate::fst::Superblock;
use crate::sector::{SECTOR_SIZE, SectorSource};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static IMAGE_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempImage {
    path: PathBuf,
}

impl TempImage {
    fn new() -> Self {
        let sequence = IMAGE_COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "hd24_mount_speed_{}_{}.h24",
            std::process::id(),
            sequence
        ));
        create_smart_hd24_image(&path, &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempImage {
    fn drop(&mut self) {
        crate::tests::support::remove_image_files(&self.path);
    }
}

fn superblock() -> Superblock {
    Superblock {
        version: *b"110 ",
        signature: [0x55, 0xaa, 0xcc, 0x33],
        audio_block_sectors: 8,
        audio_blocks_per_cluster: 4,
        superblock_sectors: 1,
        drive_info_sectors: 1,
        song_usage_start_sector: 10,
        song_usage_sectors: 2,
        drive_usage_start_sector: 12,
        drive_usage_sectors: 2,
        allocation_words: 16,
        free_clusters: 4,
        first_project_sector: 20,
        sectors_per_project: 2,
        max_projects: 4,
        max_songs_per_project: 4,
        first_song_sector: 30,
        song_entry_sectors: 2,
        song_alloc_sectors: 2,
        sectors_per_song: 4,
        current_songs: 1,
        undo_buffer_audio_blocks: 10,
        data_area_sector: 1000,
        allocatable_sectors: 4000,
        last_sector: 2047,
    }
}

fn fast_options(window: Duration) -> SpeedProbeOptions {
    SpeedProbeOptions {
        window,
        bucket: Duration::from_millis(1),
        sync_interval: Duration::from_millis(1),
        progress_interval: SPEED_TEST_PROGRESS_INTERVAL,
    }
}

struct ProbeSource {
    writable: bool,
    writes: Vec<(u64, u64)>,
    syncs: usize,
    write_delay: Duration,
    sync_delay: Duration,
    stall_after_write: Option<(usize, Duration)>,
}

impl ProbeSource {
    fn new(writable: bool, write_delay: Duration) -> Self {
        Self {
            writable,
            writes: Vec::new(),
            syncs: 0,
            write_delay,
            sync_delay: Duration::ZERO,
            stall_after_write: None,
        }
    }

    fn with_sync_delay(mut self, delay: Duration) -> Self {
        self.sync_delay = delay;
        self
    }

    fn with_stall(mut self, after_write: usize, delay: Duration) -> Self {
        self.stall_after_write = Some((after_write, delay));
        self
    }
}

impl SectorSource for ProbeSource {
    fn sector_count(&self) -> u64 {
        2048
    }

    fn is_writable(&self) -> bool {
        self.writable
    }

    fn description(&self) -> &'static str {
        "speed probe"
    }

    fn read_sectors(&mut self, _start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        buffer.fill(0);
        Ok(buffer.len() / SECTOR_SIZE)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        if !self.writable {
            return Err(SectorError::ReadOnly);
        }
        let count = buffer.len() / SECTOR_SIZE;
        let index = self.writes.len();
        self.writes.push((start, count as u64));
        std::thread::sleep(self.write_delay);
        if let Some((after, delay)) = self.stall_after_write
            && index == after
        {
            std::thread::sleep(delay);
        }
        Ok(count)
    }

    fn sync(&mut self) -> Result<(), SectorError> {
        self.syncs += 1;
        std::thread::sleep(self.sync_delay);
        Ok(())
    }
}

#[test]
fn undo_area_range_is_derived_from_superblock_geometry() {
    let (start, sectors) = undo_area_range(&superblock()).unwrap();

    assert_eq!((start, sectors), (920, 80));
}

#[test]
fn required_capture_rate_scales_with_tracks_and_high_rate_chanmult() {
    assert_eq!(required_capture_bytes_per_second(48_000, 2), 288_000);
    assert_eq!(required_capture_bytes_per_second(96_000, 2), 1_152_000);
    assert_eq!(required_capture_bytes_per_second(0, 2), 0);
}

#[test]
fn speed_headroom_derates_the_gate_by_twenty_percent() {
    assert_eq!(apply_speed_headroom(1_250_000), 1_000_000);
    assert_eq!(apply_speed_headroom(0), 0);
}

#[test]
fn progress_percent_tracks_elapsed_time_and_holds_at_ninety_nine() {
    let window = Duration::from_secs(10);

    assert_eq!(mount_progress_percent(Duration::ZERO, window), 0);
    assert_eq!(mount_progress_percent(Duration::from_secs(5), window), 50);
    assert_eq!(mount_progress_percent(Duration::from_secs(10), window), 99);
    assert_eq!(mount_progress_percent(Duration::from_secs(20), window), 99);
    assert_eq!(
        mount_progress_percent(Duration::from_secs(1), Duration::ZERO),
        0
    );
}

#[test]
fn speed_measurement_only_writes_within_the_undo_area_and_flushes() {
    let mut source = ProbeSource::new(true, Duration::ZERO);
    let mut no_progress = |_percent: u8| {};

    let result = measure_mount_write_speed_with_options(
        &mut source,
        920,
        80,
        fast_options(Duration::from_millis(2)),
        &mut no_progress,
    )
    .unwrap();

    assert!(!source.writes.is_empty());
    assert!(
        source
            .writes
            .iter()
            .all(|(start, count)| *start >= 920 && start + count <= 1000)
    );
    assert!(source.syncs >= 1);
    assert_eq!(result.undo_start_sector, 920);
    assert_eq!(result.undo_sectors, 80);
}

#[test]
fn speed_measurement_rejects_read_only_sources() {
    let mut source = ProbeSource::new(false, Duration::ZERO);

    let error = measure_mount_write_speed(&mut source, 920, 80, Duration::from_millis(1))
        .err()
        .unwrap();

    assert!(matches!(error, SectorError::ReadOnly));
    assert!(source.writes.is_empty());
    assert_eq!(source.syncs, 0);
}

#[test]
fn speed_result_compares_measured_and_required_rates() {
    let fast = MountSpeedResult {
        measured_bytes_per_second: 10_000_000,
        sustained_bytes_per_second: 12_000_000,
        worst_window_bytes_per_second: 10_000_000,
        max_stall: Duration::from_millis(5),
        required_bytes_per_second: 1_152_000,
        undo_start_sector: 920,
        undo_sectors: 80,
    };
    let slow = MountSpeedResult {
        measured_bytes_per_second: 100_000,
        ..fast
    };

    assert!(fast.sufficient());
    assert!(!slow.sufficient());
    assert_eq!(fast.with_required(42).required_bytes_per_second, 42);
}

#[test]
fn slow_probe_reports_insufficient_throughput() {
    let mut source = ProbeSource::new(true, Duration::from_millis(25));

    let measured = measure_mount_write_speed(&mut source, 920, 80, Duration::from_millis(1))
        .unwrap()
        .measured_bytes_per_second;

    assert!(measured < required_capture_bytes_per_second(48_000, 24));
}

#[test]
fn sync_stalls_are_measured_and_lower_sustained_throughput() {
    let mut source =
        ProbeSource::new(true, Duration::ZERO).with_sync_delay(Duration::from_millis(20));
    let mut no_progress = |_percent: u8| {};
    let options = SpeedProbeOptions {
        window: Duration::from_millis(5),
        bucket: Duration::from_millis(1),
        sync_interval: Duration::ZERO,
        progress_interval: SPEED_TEST_PROGRESS_INTERVAL,
    };

    let result =
        measure_mount_write_speed_with_options(&mut source, 920, 80, options, &mut no_progress)
            .unwrap();

    assert!(result.max_stall >= Duration::from_millis(20));
    assert!(result.sustained_bytes_per_second < 10_000_000);
}

#[test]
fn a_single_stall_lowers_the_worst_window() {
    let mut source =
        ProbeSource::new(true, Duration::from_micros(100)).with_stall(1, Duration::from_millis(40));
    let mut no_progress = |_percent: u8| {};
    let options = SpeedProbeOptions {
        window: Duration::from_millis(60),
        bucket: Duration::from_millis(5),
        sync_interval: Duration::ZERO,
        progress_interval: SPEED_TEST_PROGRESS_INTERVAL,
    };

    let result =
        measure_mount_write_speed_with_options(&mut source, 920, 80, options, &mut no_progress)
            .unwrap();

    assert!(result.max_stall >= Duration::from_millis(40));
    assert!(result.worst_window_bytes_per_second < result.sustained_bytes_per_second);
    assert_eq!(
        result.measured_bytes_per_second,
        result.worst_window_bytes_per_second
    );
}

#[test]
fn probe_reports_monotonic_progress_up_to_one_hundred() {
    let mut source = ProbeSource::new(true, Duration::from_micros(100));
    let mut percentages = Vec::new();
    let options = fast_options(Duration::from_millis(5));

    let _ = measure_mount_write_speed_with_options(&mut source, 920, 80, options, &mut |percent| {
        percentages.push(percent);
    })
    .unwrap();

    assert_eq!(percentages.first().copied(), Some(0));
    assert_eq!(percentages.last().copied(), Some(100));
    assert!(percentages.windows(2).all(|pair| pair[0] <= pair[1]));
}

#[test]
fn probe_repeats_progress_during_slow_iterations_to_pump_the_ui() {
    let mut source = ProbeSource::new(true, Duration::from_millis(1));
    let mut percentages = Vec::new();
    let options = SpeedProbeOptions {
        window: Duration::from_secs(1),
        bucket: Duration::from_millis(10),
        sync_interval: Duration::from_millis(100),
        progress_interval: Duration::from_millis(5),
    };

    let _ = measure_mount_write_speed_with_options(&mut source, 920, 80, options, &mut |percent| {
        percentages.push(percent);
    })
    .unwrap();

    assert_eq!(percentages.first().copied(), Some(0));
    assert_eq!(percentages.last().copied(), Some(100));
    assert!(percentages.windows(2).all(|pair| pair[0] <= pair[1]));
    assert!(
        percentages
            .windows(2)
            .any(|pair| pair[0] == pair[1] && pair[0] < 100)
    );
}

#[test]
fn catalog_speed_probe_measures_formatted_images() {
    let image = TempImage::new();
    let catalog = DriveCatalog::open(image.path(), OpenMode::ReadWrite).unwrap();
    let mut no_progress = |_percent: u8| {};

    let result = measure_catalog_write_speed_detailed(
        &catalog,
        fast_options(Duration::from_millis(10)),
        &mut no_progress,
    )
    .unwrap();

    assert!(result.measured_bytes_per_second > 0);
    assert!(result.sustained_bytes_per_second > 0);
    assert!(result.worst_window_bytes_per_second > 0);
}

#[test]
fn catalog_speed_probe_applies_headroom() {
    let image = TempImage::new();
    let catalog = DriveCatalog::open(image.path(), OpenMode::ReadWrite).unwrap();
    let mut no_progress = |_percent: u8| {};

    let measured = measure_catalog_write_speed_with_options(
        &catalog,
        fast_options(Duration::from_millis(10)),
        &mut no_progress,
    )
    .unwrap();

    assert!(measured > 0);
}

#[test]
fn catalog_speed_probe_refuses_forced_recovery_views() {
    let image = TempImage::new();
    let catalog = DriveCatalog::open_with_options(
        image.path(),
        CatalogOpenOptions::forced(OpenMode::ReadWrite),
    )
    .unwrap();

    let error = measure_catalog_write_speed(&catalog).err().unwrap();

    assert!(matches!(error, SectorError::ReadOnly));
}
