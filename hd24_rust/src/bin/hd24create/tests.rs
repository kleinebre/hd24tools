use super::*;
use hd24_rust::format::{
    AUDIO_BLOCK_SECTORS, MIN_LAST_SECTOR, parse_size_bytes as parse_size, sectors_for_size,
};
use hd24_rust::{OpenMode, SECTOR_SIZE, Superblock, WordSwapSource, open_sector_source};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(tag: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24create_{}_{}_{}.h24",
            std::process::id(),
            tag,
            id
        ));
        Self(path)
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn args(items: &[&str]) -> impl Iterator<Item = String> {
    items.iter().map(|item| (*item).to_owned())
}

#[test]
fn parses_size_suffixes() {
    assert_eq!(parse_size("512").unwrap(), 512);
    assert_eq!(parse_size("1K").unwrap(), 1024);
    assert_eq!(parse_size("2MiB").unwrap(), 2 * 1024 * 1024);
    assert_eq!(parse_size("40G").unwrap(), 40 * 1024 * 1024 * 1024);
    assert_eq!(parse_size("1t").unwrap(), 1024u64.pow(4));
    assert!(parse_size("").is_err());
    assert!(parse_size("G").is_err());
    assert!(parse_size("12X").is_err());
}

#[test]
fn converts_bytes_to_sectors_rounding_up() {
    assert_eq!(sectors_for_size("512").unwrap(), 1);
    assert_eq!(sectors_for_size("513").unwrap(), 2);
    assert_eq!(sectors_for_size("40G").unwrap(), 83_886_080);
}

#[test]
fn parses_create_arguments() {
    let options = parse_args(args(&[
        "--size=40G",
        "--output=drive.h24",
        "--volume=Studio",
        "--project=Album",
        "--force",
    ]))
    .unwrap();
    assert_eq!(options.size.as_deref(), Some("40G"));
    assert_eq!(options.output.as_deref(), Some("drive.h24"));
    assert_eq!(options.volume, "Studio");
    assert_eq!(options.project, "Album");
    assert!(options.force);

    let options = parse_args(args(&["--size", "1G", "drive.h24"])).unwrap();
    assert_eq!(options.size.as_deref(), Some("1G"));
    assert_eq!(options.output.as_deref(), Some("drive.h24"));
    assert_eq!(options.volume, "Drive Name");
    assert_eq!(options.project, "Proj Name");
    assert!(parse_args(args(&["--help"])).unwrap().help);
}

#[test]
fn rejects_bad_create_arguments() {
    assert!(parse_args(args(&["--unknown"])).is_err());
    assert!(parse_args(args(&["--size"])).is_err());
    assert!(parse_args(args(&["a.h24", "b.h24"])).is_err());
}

#[test]
fn formats_size_units() {
    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(1024), "1.00 KiB");
    assert_eq!(format_bytes(40 * 1024 * 1024 * 1024), "40.00 GiB");
}

#[test]
fn creates_and_formats_a_smart_image() {
    let temp = TempPath::new("create");
    let params = FormatParams::new(MIN_LAST_SECTOR + 1);
    let geometry = create_smart_hd24_image(temp.path(), &params, false).unwrap();
    assert_eq!(geometry.last_sector, MIN_LAST_SECTOR);
    assert_eq!(geometry.free_clusters, 1);

    let virtual_size = u64::from(params.total_sectors) * SECTOR_SIZE as u64;
    let actual_size = std::fs::metadata(temp.path()).unwrap().len();
    assert!(actual_size < 16 * 1024 * 1024);
    assert!(actual_size < virtual_size / 10);

    let source = open_sector_source(temp.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(source.description(), "smart");
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    assert_eq!(superblock.last_sector, MIN_LAST_SECTOR);
    assert_eq!(superblock.allocatable_sectors, AUDIO_BLOCK_SECTORS);
    assert_eq!(superblock.audio_blocks_per_cluster, 1);
    assert_eq!(superblock.free_clusters, 1);
}
