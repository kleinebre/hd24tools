use super::{
    MountSpeedResult, measure_catalog_write_speed, measure_mount_write_speed,
    required_capture_bytes_per_second, undo_area_range,
};
use crate::SectorError;
use crate::catalog::{CatalogOpenOptions, DriveCatalog};
use crate::fst::Superblock;
use crate::format::{MIN_TOTAL_SECTORS, FormatParams, create_smart_hd24_image};
use crate::sector::{SECTOR_SIZE, SectorSource};
use crate::OpenMode;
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
        let _ = std::fs::remove_file(&self.path);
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

struct ProbeSource {
    writable: bool,
    writes: Vec<(u64, u64)>,
    delay: Duration,
}

impl ProbeSource {
    fn new(writable: bool, delay: Duration) -> Self {
        Self {
            writable,
            writes: Vec::new(),
            delay,
        }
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
        self.writes.push((start, count as u64));
        std::thread::sleep(self.delay);
        Ok(count)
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
fn speed_measurement_only_writes_within_the_undo_area() {
    let mut source = ProbeSource::new(true, Duration::ZERO);

    measure_mount_write_speed(&mut source, 920, 80, Duration::from_millis(1)).unwrap();

    assert!(!source.writes.is_empty());
    assert!(
        source
            .writes
            .iter()
            .all(|(start, count)| *start >= 920 && start + count <= 1000)
    );
}

#[test]
fn speed_measurement_rejects_read_only_sources() {
    let mut source = ProbeSource::new(false, Duration::ZERO);

    let error = measure_mount_write_speed(&mut source, 920, 80, Duration::from_millis(1))
        .err()
        .unwrap();

    assert!(matches!(error, SectorError::ReadOnly));
    assert!(source.writes.is_empty());
}

#[test]
fn speed_result_compares_measured_and_required_rates() {
    let fast = MountSpeedResult {
        measured_bytes_per_second: 10_000_000,
        required_bytes_per_second: 1_152_000,
        undo_start_sector: 920,
        undo_sectors: 80,
    };
    let slow = MountSpeedResult {
        measured_bytes_per_second: 100_000,
        required_bytes_per_second: 1_152_000,
        undo_start_sector: 920,
        undo_sectors: 80,
    };

    assert!(fast.sufficient());
    assert!(!slow.sufficient());
}

#[test]
fn slow_probe_reports_insufficient_throughput() {
    let mut source = ProbeSource::new(true, Duration::from_millis(10));

    let measured = measure_mount_write_speed(&mut source, 920, 80, Duration::from_millis(2))
        .unwrap();

    assert!(measured < required_capture_bytes_per_second(48_000, 24));
}

#[test]
fn catalog_speed_probe_measures_formatted_images() {
    let image = TempImage::new();
    let catalog = DriveCatalog::open(image.path(), OpenMode::ReadWrite).unwrap();

    let measured = measure_catalog_write_speed(&catalog).unwrap();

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
