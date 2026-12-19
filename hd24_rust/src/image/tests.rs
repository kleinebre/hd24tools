use super::*;
use crate::catalog::DriveCatalog;
use crate::format::{FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image};
use crate::open_sector_source;
use std::fs::File;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "hd24_rust_image_{prefix}_{}_{}.h24",
            std::process::id(),
            id
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        crate::tests::support::remove_image_files(&self.0);
    }
}

#[test]
fn saves_smart_image_to_raw_image() {
    let smart = TempPath::new("source");
    let raw = TempPath::new("output");
    create_smart_hd24_image(smart.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();

    assert_eq!(
        save_drive_image(smart.path(), raw.path(), false).unwrap(),
        u64::from(MIN_TOTAL_SECTORS)
    );

    let mut source = open_sector_source(smart.path(), OpenMode::ReadOnly).unwrap();
    let mut output = open_sector_source(raw.path(), OpenMode::ReadOnly).unwrap();
    let mut source_sectors = vec![0u8; SECTOR_SIZE * 16];
    let mut output_sectors = vec![0u8; SECTOR_SIZE * 16];
    source.read_sectors(0, &mut source_sectors).unwrap();
    output.read_sectors(0, &mut output_sectors).unwrap();
    assert_eq!(source_sectors, output_sectors);

    let catalog = DriveCatalog::open(raw.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.volume_name, "Drive Name");
}

#[test]
fn save_respects_overwrite_and_rejects_same_file() {
    let smart = TempPath::new("source");
    let raw = TempPath::new("output");
    create_smart_hd24_image(smart.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    File::create(raw.path()).unwrap();

    assert!(matches!(
        save_drive_image(smart.path(), raw.path(), false),
        Err(SectorError::AlreadyExists)
    ));
    assert_eq!(
        save_drive_image(smart.path(), raw.path(), true).unwrap(),
        u64::from(MIN_TOTAL_SECTORS)
    );
    assert!(matches!(
        save_drive_image(smart.path(), smart.path(), true),
        Err(SectorError::Unsupported(_))
    ));
}

#[test]
fn formats_existing_image_with_new_names() {
    let path = TempPath::new("format");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();

    let geometry = format_image(path.path(), "Studio", "Album").unwrap();
    assert_eq!(geometry.total_sectors, MIN_TOTAL_SECTORS);

    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.volume_name, "Studio");
    assert_eq!(catalog.projects[0].name, "Album");
}

#[test]
fn format_rejects_an_image_below_minimum_size() {
    let path = TempPath::new("small");
    let source = RawSectorSource::create(path.path(), 1, false).unwrap();
    drop(source);

    assert!(format_image(path.path(), "Studio", "Album").is_err());
}
