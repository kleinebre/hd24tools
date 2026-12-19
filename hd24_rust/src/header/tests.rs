use super::*;
use crate::catalog::DriveCatalog;
use crate::format::{
    AUDIO_BLOCK_SECTORS, FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image,
};
use crate::{OpenMode, create_song};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "hd24_rust_header_{prefix}_{}_{}.h24",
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
fn saves_leading_metadata_to_a_header_file() {
    let image = TempPath::new("image");
    let header = TempPath::new("header");
    let params = FormatParams {
        total_sectors: MIN_TOTAL_SECTORS,
        volume_name: "Studio".to_owned(),
        project_name: "Album".to_owned(),
    };
    create_smart_hd24_image(image.path(), &params, false).unwrap();

    assert_eq!(
        save_header_file(image.path(), header.path(), false).unwrap(),
        DEFAULT_HEADER_SECTORS
    );

    let catalog = DriveCatalog::open(header.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.volume_name, "Studio");
    assert_eq!(catalog.projects[0].name, "Album");
}

#[test]
fn recovery_writes_length_into_header_without_touching_drive() {
    let image = TempPath::new("image");
    let header = TempPath::new("header");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 40;
    create_smart_hd24_image(image.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(image.path(), 1, "Recording", 48_000, 24).unwrap();

    assert_eq!(
        recover_song_from_power_failure(image.path(), header.path(), 1, 1, 96_000).unwrap(),
        98_304
    );

    let original = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(original.projects[0].songs[0].duration, "00:00:00.00");
    let repaired = DriveCatalog::open(header.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(repaired.projects[0].songs[0].duration, "00:00:02.01");
}

#[test]
fn save_header_rejects_same_file() {
    let image = TempPath::new("image");
    create_smart_hd24_image(image.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();

    assert!(matches!(
        save_header_file(image.path(), image.path(), true),
        Err(SectorError::Unsupported(_))
    ));
}
