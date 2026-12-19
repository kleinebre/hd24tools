use super::*;
use crate::format::{FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image};
use crate::fst::LocatePoint;
use crate::{format_image, save_header_file};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(tag: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24_catalog_{}_{}_{}.h24",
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
        crate::tests::support::remove_image_files(&self.0);
    }
}

fn fixture(name: &str) -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../images")
        .join(name)
}

#[test]
fn empty_catalog_reports_no_drive() {
    let catalog = DriveCatalog::empty();

    assert_eq!(catalog.volume_name, "No drive selected");
    assert_eq!(catalog.fs_version, "-");
    assert_eq!(catalog.project_count, 0);
    assert!(catalog.projects.is_empty());
    assert!(catalog.catalog_text().contains("No valid HD24 drive"));
}

#[test]
fn catalog_opens_empty_formatted_smart_image() {
    let temp = TempPath::new("empty");
    let params = FormatParams {
        total_sectors: MIN_TOTAL_SECTORS,
        volume_name: "Test Volume".to_owned(),
        project_name: "Test Project".to_owned(),
    };
    create_smart_hd24_image(temp.path(), &params, false).unwrap();

    let catalog = DriveCatalog::open(temp.path(), OpenMode::ReadOnly).unwrap();

    assert_eq!(catalog.volume_name, "Test Volume");
    assert_eq!(catalog.fs_version, "1.10");
    assert_eq!(catalog.project_count, 1);
    assert_eq!(catalog.projects.len(), 1);
    assert_eq!(catalog.projects[0].name, "Test Project");
    assert!(catalog.projects[0].songs.is_empty());
    assert_eq!(catalog.free_clusters, 1);
    assert!(catalog.catalog_text().contains("There are no songs"));
}

#[test]
fn forced_open_accepts_non_fst_image() {
    let temp = TempPath::new("forced");
    std::fs::write(temp.path(), vec![0u8; SECTOR_SIZE * 64]).unwrap();

    assert!(matches!(
        DriveCatalog::open(temp.path(), OpenMode::ReadOnly),
        Err(SectorError::InvalidSuperblock(_))
    ));
    let catalog = DriveCatalog::open_with_options(
        temp.path(),
        CatalogOpenOptions::forced(OpenMode::ReadOnly),
    )
    .unwrap();

    assert!(catalog.forced);
    assert_eq!(catalog.path, *temp.path());
    assert_eq!(catalog.project_count, 0);
    assert!(catalog.projects.is_empty());
}

#[test]
fn header_overlay_catalog_uses_header_metadata_and_base_data_path() {
    let image = TempPath::new("overlay_image");
    let header = TempPath::new("overlay_header");
    let params = FormatParams {
        total_sectors: MIN_TOTAL_SECTORS,
        volume_name: "Before".to_owned(),
        project_name: "Album".to_owned(),
    };
    create_smart_hd24_image(image.path(), &params, false).unwrap();
    save_header_file(image.path(), header.path(), false).unwrap();
    format_image(image.path(), "After", "Fresh").unwrap();

    let catalog = DriveCatalog::open_with_options(
        image.path(),
        CatalogOpenOptions::with_header(OpenMode::ReadOnly, header.path()),
    )
    .unwrap();

    assert_eq!(catalog.path, *image.path());
    assert_eq!(
        catalog.header_path.as_deref(),
        Some(header.path().as_path())
    );
    assert!(!catalog.forced);
    assert_eq!(catalog.volume_name, "Before");
    assert_eq!(catalog.projects[0].name, "Album");
    assert_eq!(
        DriveCatalog::open(image.path(), OpenMode::ReadOnly)
            .unwrap()
            .volume_name,
        "After"
    );
}

#[test]
fn catalog_reads_longliverec_fixture() {
    let path = fixture("longliverec.h24");
    if !path.exists() {
        return;
    }

    let catalog = DriveCatalog::open(&path, OpenMode::ReadOnly).unwrap();

    assert_eq!(catalog.volume_name, "LongLiveRec");
    assert_eq!(catalog.fs_version, "1.10");
    assert_eq!(catalog.project_count, 4);
    assert_eq!(catalog.projects.len(), 4);
    assert_eq!(catalog.projects[0].name, "44.1 kHz");
    assert_eq!(catalog.projects[0].songs.len(), 5);
    assert_eq!(catalog.projects[0].songs[0].name, "2 Tracks");
    assert_eq!(catalog.projects[0].songs[4].name, "24Tracks");
    assert_eq!(catalog.projects[2].songs.len(), 4);
    assert_eq!(catalog.projects[3].songs[3].logical_channels, 12);

    let text = catalog.catalog_text();
    assert!(text.contains("Project 1: 44.1 kHz"));
    assert!(text.contains("24Tracks"));
    assert!(text.contains("88200 Hz"));
}

#[test]
fn catalog_text_marks_write_protected_songs() {
    let catalog = DriveCatalog {
        path: PathBuf::from("memory"),
        volume_name: "Volume".to_owned(),
        fs_version: "1.10".to_owned(),
        project_count: 1,
        free_clusters: 0,
        cluster_size_sectors: 1,
        header_path: None,
        forced: false,
        projects: vec![ProjectCatalog {
            name: "Project".to_owned(),
            songs: vec![SongCatalog {
                name: "Protected".to_owned(),
                duration: "00:00:01.00".to_owned(),
                logical_channels: 2,
                sample_rate: 48_000,
                bit_depth: 24,
                write_protected: true,
                track_slips: vec![0, 0],
                locate_points: Vec::new(),
                locate_point_names: Vec::new(),
                locate_point_wamples: Vec::new(),
                recorded_size_mb: 0,
                allocated_size_mb: 0,
            }],
        }],
    };

    assert!(catalog.catalog_text().contains("Protected"));
    assert!(catalog.catalog_text().contains("48000 Hz*"));
}

fn catalog_with_options_data() -> DriveCatalog {
    DriveCatalog {
        path: PathBuf::from("memory"),
        volume_name: "Volume".to_owned(),
        fs_version: "1.10".to_owned(),
        project_count: 1,
        free_clusters: 0,
        cluster_size_sectors: 1,
        header_path: None,
        forced: false,
        projects: vec![ProjectCatalog {
            name: "Project".to_owned(),
            songs: vec![SongCatalog {
                name: "Song".to_owned(),
                duration: "00:00:10.00".to_owned(),
                logical_channels: 2,
                sample_rate: 48_000,
                bit_depth: 24,
                write_protected: false,
                track_slips: vec![0, 0],
                locate_points: Vec::new(),
                locate_point_names: vec!["START".to_owned(), "PUNCH".to_owned()],
                locate_point_wamples: vec![0, 480_000],
                recorded_size_mb: 7,
                allocated_size_mb: 9,
            }],
        }],
    }
}

#[test]
fn catalog_text_with_options_lists_nonzero_locate_points_and_recorded_size() {
    let text = catalog_with_options_data().catalog_text_with_options(CatalogOptions {
        locate_points: 1,
        song_size: 1,
    });

    assert!(!text.contains("00: START"));
    assert!(text.contains("                01: PUNCH    00:00:10.00"));
    assert!(text.contains("Recorded size:"));
    assert!(!text.contains("Allocated size:"));
}

#[test]
fn catalog_text_with_options_lists_all_locate_points_and_allocated_size() {
    let text = catalog_with_options_data().catalog_text_with_options(CatalogOptions {
        locate_points: 2,
        song_size: 2,
    });

    assert!(text.contains("                00: START    00:00:00.00"));
    assert!(text.contains("                01: PUNCH    00:00:10.00"));
    assert!(text.contains("Allocated size:"));
    assert!(!text.contains("Recorded size:"));
}

#[test]
fn catalog_text_with_options_omits_locate_points_and_sizes_when_disabled() {
    let text = catalog_with_options_data().catalog_text_with_options(CatalogOptions {
        locate_points: 0,
        song_size: 0,
    });

    assert!(!text.contains("PUNCH"));
    assert!(!text.contains("size:"));
}

fn free_space_catalog() -> DriveCatalog {
    DriveCatalog {
        path: PathBuf::from("memory"),
        volume_name: "Volume".to_owned(),
        fs_version: "1.10".to_owned(),
        project_count: 0,
        free_clusters: 1_000_000,
        cluster_size_sectors: 10,
        header_path: None,
        forced: false,
        projects: Vec::new(),
    }
}

#[test]
fn free_space_preview_rejects_zero_rate_or_tracks() {
    let catalog = free_space_catalog();

    assert_eq!(catalog.free_space_string(0, 24), "0 hr 00 min 00 sec");
    assert_eq!(catalog.free_space_string(48_000, 0), "0 hr 00 min 00 sec");
    assert_ne!(catalog.free_space_string(48_000, 24), "0 hr 00 min 00 sec");
}

#[test]
fn free_space_helpers_match_cluster_geometry_and_time_formula() {
    let catalog = free_space_catalog();

    assert_eq!(catalog.free_bytes(), 5_120_000_000);
    assert_eq!(
        DriveCatalog::free_seconds_for_bytes(3 * 48_000 * 2 * 3600, 48_000, 2),
        3600
    );
    assert_eq!(catalog.free_seconds(48_000, 24), 1481);
}

#[test]
fn locate_point_labels_match_cpp_format() {
    let mut song = SongEntry::parse(&[0u8; crate::fst::SONG_INFO_BYTES]);
    song.sample_rate = 48_000;
    song.physical_channels = 24;
    song.wamples = 48_000 * 3;
    song.locate_points[0] = LocatePoint {
        timecode: 0,
        name: *b"        ",
    };
    song.locate_points[1] = LocatePoint {
        timecode: 48_000,
        name: *b"VERSE   ",
    };

    let (labels, names, wamples) = locate_point_data(&song);

    assert_eq!(labels.len(), 26);
    assert_eq!(labels[0], "START: 00:00:00.00");
    assert_eq!(labels[1], "01: +00:00:01.00  VERSE");
    assert_eq!(labels[25], "END: +00:00:03.00");
    assert_eq!(names[1], "VERSE   ");
    assert_eq!(names[25], "END");
    assert_eq!(wamples[1], 48_000);
    assert_eq!(wamples[25], 48_000 * 3);
}

#[test]
fn last_selection_indices_follow_stored_sector_pointers() {
    use crate::mutation::{create_project, create_song, set_last_project, set_last_song};

    let temp = TempPath::new("last_selection");
    create_smart_hd24_image(temp.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    create_project(temp.path(), "Second").unwrap();
    create_song(temp.path(), 1, "First", 48_000, 2).unwrap();
    create_song(temp.path(), 1, "Second", 48_000, 2).unwrap();
    set_last_project(temp.path(), 1).unwrap();
    set_last_song(temp.path(), 1, 2).unwrap();

    assert_eq!(last_project_index(temp.path()).unwrap(), Some(0));
    assert_eq!(last_song_index(temp.path(), 1).unwrap(), Some(2));
}
