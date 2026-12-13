use super::*;
use crate::catalog::DriveCatalog;
use crate::format::{
    AUDIO_BLOCK_SECTORS, DATA_AREA_SECTOR, FIRST_PROJECT_SECTOR, FormatParams, MIN_TOTAL_SECTORS,
    create_smart_hd24_image,
};
use crate::fst::checksum::metadata_block_checksum_valid;
use crate::fst::commit::commit_ok_sectors;
use crate::fst::{
    DriveUsageTable, FileAllocationTable, LOCATE_POINT_COUNT, LOCATE_PUNCH_IN, LOCATE_PUNCH_OUT,
    SONG_MAX_TRACKS, track_slip_limit,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "hd24_rust_{prefix}_{}_{}.h24",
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
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn renames_volume_and_rewrites_matching_drive_info() {
    let renamed = TempPath::new("mutation_renamed");
    let reference = TempPath::new("mutation_reference");
    let old = FormatParams {
        total_sectors: MIN_TOTAL_SECTORS,
        volume_name: "Old Volume".to_owned(),
        project_name: "Project".to_owned(),
    };
    let new = FormatParams {
        total_sectors: MIN_TOTAL_SECTORS,
        volume_name: "New Volume".to_owned(),
        project_name: "Project".to_owned(),
    };
    create_smart_hd24_image(renamed.path(), &old, false).unwrap();
    create_smart_hd24_image(reference.path(), &new, false).unwrap();

    set_volume_name(renamed.path(), "New Volume").unwrap();

    let catalog = DriveCatalog::open(renamed.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.volume_name, "New Volume");

    let mut renamed_source = open_sector_source(renamed.path(), OpenMode::ReadOnly).unwrap();
    let mut reference_source = open_sector_source(reference.path(), OpenMode::ReadOnly).unwrap();
    let mut renamed_sector = [0u8; SECTOR_SIZE];
    let mut reference_sector = [0u8; SECTOR_SIZE];
    renamed_source
        .read_sector(DRIVE_INFO_SECTOR, &mut renamed_sector)
        .unwrap();
    reference_source
        .read_sector(DRIVE_INFO_SECTOR, &mut reference_sector)
        .unwrap();
    assert_eq!(renamed_sector, reference_sector);
}

#[test]
fn rename_truncates_long_names_like_the_cpp_frontend() {
    let path = TempPath::new("mutation_long");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    let long_name = "x".repeat(80);
    set_volume_name(path.path(), &long_name).unwrap();

    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.volume_name, "x".repeat(64));
}

#[test]
fn rename_rejects_read_only_sources() {
    let path = TempPath::new("mutation_read_only");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    let mut source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    assert!(matches!(
        set_volume_name_on_source(&mut source, "Nope"),
        Err(SectorError::ReadOnly)
    ));
}

#[test]
fn renames_project_and_rewrites_matching_project_info() {
    let renamed = TempPath::new("mutation_project_renamed");
    let reference = TempPath::new("mutation_project_reference");
    let old = FormatParams {
        total_sectors: MIN_TOTAL_SECTORS,
        volume_name: "Volume".to_owned(),
        project_name: "Old Project".to_owned(),
    };
    let new = FormatParams {
        total_sectors: MIN_TOTAL_SECTORS,
        volume_name: "Volume".to_owned(),
        project_name: "New Project".to_owned(),
    };
    create_smart_hd24_image(renamed.path(), &old, false).unwrap();
    create_smart_hd24_image(reference.path(), &new, false).unwrap();

    set_project_name(renamed.path(), 1, "New Project").unwrap();

    let catalog = DriveCatalog::open(renamed.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.projects[0].name, "New Project");

    let mut renamed_source = open_sector_source(renamed.path(), OpenMode::ReadOnly).unwrap();
    let mut reference_source = open_sector_source(reference.path(), OpenMode::ReadOnly).unwrap();
    let mut renamed_sector = [0u8; SECTOR_SIZE];
    let mut reference_sector = [0u8; SECTOR_SIZE];
    renamed_source
        .read_sector(FIRST_PROJECT_SECTOR as u64, &mut renamed_sector)
        .unwrap();
    reference_source
        .read_sector(FIRST_PROJECT_SECTOR as u64, &mut reference_sector)
        .unwrap();
    assert_eq!(renamed_sector, reference_sector);
}

#[test]
fn project_rename_rejects_invalid_indices() {
    let path = TempPath::new("mutation_project_invalid");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    let source = open_sector_source(path.path(), OpenMode::ReadWrite).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert!(matches!(
        set_project_name_on_source(&mut fst, 0, "Nope"),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_project_name_on_source(&mut fst, 99, "Nope"),
        Err(SectorError::InvalidMetadata(_))
    ));
}

#[test]
fn renames_song_in_a_copied_fixture() {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../images/longliverec.h24");
    if !fixture.exists() {
        return;
    }
    let path = TempPath::new("mutation_song_renamed");
    std::fs::copy(&fixture, path.path()).unwrap();

    set_song_name(path.path(), 1, 1, "Renamed Song").unwrap();

    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.projects[0].songs[0].name, "Renamed Song");
}

#[test]
fn song_rename_rejects_invalid_indices() {
    let path = TempPath::new("mutation_song_invalid");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    let source = open_sector_source(path.path(), OpenMode::ReadWrite).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert!(matches!(
        set_song_name_on_source(&mut fst, 0, 1, "Nope"),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_name_on_source(&mut fst, 1, 0, "Nope"),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_name_on_source(&mut fst, 1, 1, "Nope"),
        Err(SectorError::InvalidMetadata(_))
    ));
}

#[test]
fn sorts_project_songs_like_cpp_alphabetical_order() {
    let path = TempPath::new("mutation_sort_songs");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();
    create_song(path.path(), 1, "Zulu", 48_000, 24).unwrap();
    create_song(path.path(), 1, "alpha", 48_000, 24).unwrap();
    create_song(path.path(), 1, "Mike", 48_000, 24).unwrap();

    sort_project_songs(path.path(), 1).unwrap();

    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    let names = catalog.projects[0]
        .songs
        .iter()
        .map(|song| song.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["Mike", "Zulu", "alpha"]);
}

#[test]
fn sorting_project_songs_rejects_bad_indices_and_read_only_sources() {
    let path = TempPath::new("mutation_sort_invalid");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    assert!(matches!(
        sort_project_songs(path.path(), 0),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        sort_project_songs(path.path(), 2),
        Err(SectorError::InvalidMetadata(_))
    ));

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert!(matches!(
        sort_project_songs_on_source(&mut fst, 1),
        Err(SectorError::ReadOnly)
    ));
}

#[test]
fn sorting_a_project_with_fewer_than_two_songs_is_a_no_op() {
    let path = TempPath::new("mutation_sort_single_song");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();
    create_song(path.path(), 1, "Only", 48_000, 24).unwrap();

    sort_project_songs(path.path(), 1).unwrap();

    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.projects[0].songs.len(), 1);
    assert_eq!(catalog.projects[0].songs[0].name, "Only");
}

#[test]
fn toggles_song_write_protection_in_a_copied_fixture() {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../images/longliverec.h24");
    if !fixture.exists() {
        return;
    }
    let path = TempPath::new("mutation_song_lock");
    std::fs::copy(&fixture, path.path()).unwrap();

    let before = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    let original = before.projects[0].songs[0].clone();
    assert!(!original.write_protected);

    set_song_write_protected(path.path(), 1, 1, true).unwrap();
    let after_lock = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert!(after_lock.projects[0].songs[0].write_protected);
    let mut locked = after_lock.projects[0].songs[0].clone();
    locked.write_protected = false;
    assert_eq!(locked, original);

    set_song_write_protected(path.path(), 1, 1, false).unwrap();
    let after_unlock = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(after_unlock.projects[0].songs[0], original);
}

#[test]
fn song_write_protect_rejects_invalid_indices_and_read_only_sources() {
    let path = TempPath::new("mutation_song_lock_invalid");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    let source = open_sector_source(path.path(), OpenMode::ReadWrite).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert!(matches!(
        set_song_write_protected_on_source(&mut fst, 0, 1, true),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_write_protected_on_source(&mut fst, 1, 0, true),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_write_protected_on_source(&mut fst, 1, 1, true),
        Err(SectorError::InvalidMetadata(_))
    ));

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert!(matches!(
        set_song_write_protected_on_source(&mut fst, 1, 1, true),
        Err(SectorError::ReadOnly)
    ));
}

#[test]
fn restamps_song_sample_rate_within_compatible_pairs() {
    let path = TempPath::new("mutation_song_samplerate");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();
    create_song(path.path(), 1, "Rate", 44_100, 24).unwrap();

    set_song_sample_rate(path.path(), 1, 1, 48_000).unwrap();
    let after = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(after.projects[0].songs[0].sample_rate, 48_000);

    set_song_sample_rate(path.path(), 1, 1, 44_100).unwrap();
    let after = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(after.projects[0].songs[0].sample_rate, 44_100);

    create_song(path.path(), 1, "High", 88_200, 12).unwrap();
    set_song_sample_rate(path.path(), 1, 2, 96_000).unwrap();
    let after = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(after.projects[0].songs[1].sample_rate, 96_000);
}

#[test]
fn restamp_song_sample_rate_rejects_invalid_pairs_indices_and_read_only() {
    let path = TempPath::new("mutation_song_samplerate_invalid");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();
    create_song(path.path(), 1, "Rate", 44_100, 24).unwrap();

    assert!(matches!(
        set_song_sample_rate(path.path(), 1, 1, 96_000),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_sample_rate(path.path(), 0, 1, 48_000),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_sample_rate(path.path(), 1, 2, 48_000),
        Err(SectorError::InvalidMetadata(_))
    ));

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert!(matches!(
        set_song_sample_rate_on_source(&mut fst, 1, 1, 48_000),
        Err(SectorError::ReadOnly)
    ));
}

#[test]
fn sets_song_locate_position_in_a_copied_fixture() {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../images/longliverec.h24");
    if !fixture.exists() {
        return;
    }
    let path = TempPath::new("mutation_locate");
    std::fs::copy(&fixture, path.path()).unwrap();
    let before = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    let original = before.projects[0].songs[0].clone();
    let position = original.locate_point_wamples[LOCATE_PUNCH_IN] + original.sample_rate * 2;

    set_song_locate_position(path.path(), 1, 1, LOCATE_PUNCH_IN, position).unwrap();

    let after = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    let mut updated = after.projects[0].songs[0].clone();
    assert_eq!(updated.locate_point_wamples[LOCATE_PUNCH_IN], position);
    assert_ne!(
        updated.locate_points[LOCATE_PUNCH_IN],
        original.locate_points[LOCATE_PUNCH_IN]
    );
    updated.locate_points[LOCATE_PUNCH_IN] = original.locate_points[LOCATE_PUNCH_IN].clone();
    updated.locate_point_wamples[LOCATE_PUNCH_IN] = original.locate_point_wamples[LOCATE_PUNCH_IN];
    assert_eq!(updated, original);
}

#[test]
fn sets_song_locate_point_name_and_position_in_a_copied_fixture() {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../images/longliverec.h24");
    if !fixture.exists() {
        return;
    }
    let path = TempPath::new("mutation_locate_edit");
    std::fs::copy(&fixture, path.path()).unwrap();
    let before = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    let original = before.projects[0].songs[0].clone();
    let position = original.locate_point_wamples[LOCATE_PUNCH_IN] + original.sample_rate * 2;

    set_song_locate_point(path.path(), 1, 1, LOCATE_PUNCH_IN, position, "ABC").unwrap();

    let after = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    let mut updated = after.projects[0].songs[0].clone();
    assert_eq!(updated.locate_point_wamples[LOCATE_PUNCH_IN], position);
    assert_eq!(updated.locate_point_names[LOCATE_PUNCH_IN], "ABC     ");
    updated.locate_points[LOCATE_PUNCH_IN] = original.locate_points[LOCATE_PUNCH_IN].clone();
    updated.locate_point_wamples[LOCATE_PUNCH_IN] = original.locate_point_wamples[LOCATE_PUNCH_IN];
    updated.locate_point_names[LOCATE_PUNCH_IN] =
        original.locate_point_names[LOCATE_PUNCH_IN].clone();
    assert_eq!(updated, original);
}

#[test]
fn set_locate_point_rejects_invalid_index_and_truncates_long_names() {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../images/longliverec.h24");
    if !fixture.exists() {
        return;
    }
    let path = TempPath::new("mutation_locate_edit_limits");
    std::fs::copy(&fixture, path.path()).unwrap();
    let before = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    let position = before.projects[0].songs[0].locate_point_wamples[LOCATE_PUNCH_IN];

    set_song_locate_point(path.path(), 1, 1, LOCATE_PUNCH_IN, position, "TOOLONGNAME").unwrap();

    let after = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(
        after.projects[0].songs[0].locate_point_names[LOCATE_PUNCH_IN],
        "TOOLONGN"
    );

    let source = open_sector_source(path.path(), OpenMode::ReadWrite).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert!(matches!(
        set_song_locate_point_on_source(&mut fst, 1, 1, LOCATE_POINT_COUNT, position, "ABC"),
        Err(SectorError::InvalidMetadata(_))
    ));
}

#[test]
fn sets_song_track_slip_in_metadata_and_catalog() {
    let path = TempPath::new("mutation_track_slip");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    create_song(path.path(), 1, "Slipped", 48_000, 4).unwrap();

    assert_eq!(set_song_track_slip(path.path(), 1, 1, 1, 480).unwrap(), 480);
    let (_, song, _, _) = song_metadata(path.path(), 1);
    assert_eq!(song.track_slips[1], 480);
    assert_eq!(song.track_slip(1), 480);
    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.projects[0].songs[0].track_slips[1], 480);

    assert_eq!(
        set_song_track_slip(path.path(), 1, 1, 2, -240).unwrap(),
        -240
    );
    let (_, song, _, _) = song_metadata(path.path(), 1);
    assert_eq!(song.track_slips[2], -240);
}

#[test]
fn track_slip_is_clamped_and_rejects_invalid_targets() {
    let path = TempPath::new("mutation_track_slip_limits");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    create_song(path.path(), 1, "Limits", 48_000, 4).unwrap();

    assert_eq!(
        set_song_track_slip(path.path(), 1, 1, 0, 99_999).unwrap(),
        track_slip_limit(48_000)
    );
    let (_, positive, _, _) = song_metadata(path.path(), 1);
    assert_eq!(positive.track_slips[0], track_slip_limit(48_000));

    assert_eq!(
        set_song_track_slip(path.path(), 1, 1, 0, -99_999).unwrap(),
        -track_slip_limit(48_000)
    );
    let (_, song, _, _) = song_metadata(path.path(), 1);
    assert_eq!(song.track_slips[0], -track_slip_limit(48_000));

    let read_only = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(read_only);
    assert!(matches!(
        set_song_track_slip_on_source(&mut fst, 0, 1, 0, 1),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_track_slip_on_source(&mut fst, 1, 0, 0, 1),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_track_slip_on_source(&mut fst, 1, 1, SONG_MAX_TRACKS, 1),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_track_slip_on_source(&mut fst, 1, 1, 0, 1),
        Err(SectorError::ReadOnly)
    ));
}

#[test]
fn track_slip_rejects_write_protected_song() {
    let path = TempPath::new("mutation_track_slip_protected");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    create_song(path.path(), 1, "Locked", 48_000, 4).unwrap();
    set_song_write_protected(path.path(), 1, 1, true).unwrap();

    assert!(matches!(
        set_song_track_slip(path.path(), 1, 1, 0, 480),
        Err(SectorError::InvalidMetadata(_))
    ));
}

#[test]
fn high_rate_track_slip_updates_both_physical_slots() {
    let path = TempPath::new("mutation_track_slip_high_rate");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    create_song(path.path(), 1, "High", 96_000, 2).unwrap();

    set_song_track_slip(path.path(), 1, 1, 0, 480).unwrap();

    let (_, song, _, _) = song_metadata(path.path(), 1);
    assert_eq!(song.physical_channels, 4);
    assert_eq!(song.track_slips[0], 480);
    assert_eq!(song.track_slips[1], 480);
    assert_eq!(song.track_slip(0), 480);
}

#[test]
fn set_locate_position_rejects_invalid_index_and_read_only_sources() {
    let path = TempPath::new("mutation_locate_invalid");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    let source = open_sector_source(path.path(), OpenMode::ReadWrite).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert!(matches!(
        set_song_locate_position_on_source(&mut fst, 1, 1, LOCATE_POINT_COUNT, 1),
        Err(SectorError::InvalidMetadata(_))
    ));

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert!(matches!(
        set_song_locate_position_on_source(&mut fst, 1, 1, LOCATE_PUNCH_IN, 1),
        Err(SectorError::ReadOnly)
    ));
}

#[test]
fn creates_empty_project_and_updates_drive_info() {
    let path = TempPath::new("mutation_create_project");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    assert_eq!(create_project(path.path(), "Second").unwrap(), 2);

    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.project_count, 2);
    assert_eq!(catalog.projects[0].name, params.project_name);
    assert_eq!(catalog.projects[1].name, "Second");
    assert!(catalog.projects[1].songs.is_empty());

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    let drive = DriveInfo::read(&mut fst).unwrap();
    assert_eq!(drive.project_count, 2);
    assert_eq!(drive.last_project_sector, FIRST_PROJECT_SECTOR + 1);
    assert_eq!(
        drive.project_sectors(superblock.max_projects).nth(1),
        Some(FIRST_PROJECT_SECTOR + 1)
    );
    let project = ProjectInfo::read(&mut fst, FIRST_PROJECT_SECTOR + 1).unwrap();
    assert_eq!(project.name(), "Second");
    assert_eq!(project.song_count, 0);
}

#[test]
fn deletes_empty_project_and_shifts_remaining_projects() {
    let path = TempPath::new("mutation_delete_project");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();
    create_project(path.path(), "Second").unwrap();

    delete_project(path.path(), 1).unwrap();

    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.project_count, 1);
    assert_eq!(catalog.projects.len(), 1);
    assert_eq!(catalog.projects[0].name, "Second");

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    let drive = DriveInfo::read(&mut fst).unwrap();
    assert_eq!(drive.project_count, 1);
    assert_eq!(drive.last_project_sector, FIRST_PROJECT_SECTOR + 1);
    assert_eq!(
        drive.project_sectors(superblock.max_projects).next(),
        Some(FIRST_PROJECT_SECTOR + 1)
    );
    assert_eq!(
        drive.project_sectors(superblock.max_projects).nth(1),
        Some(0)
    );
}

#[test]
fn project_create_and_delete_reject_read_only_sources() {
    let path = TempPath::new("mutation_project_read_only");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert!(matches!(
        create_project_on_source(&mut fst, "Nope"),
        Err(SectorError::ReadOnly)
    ));
    assert!(matches!(
        delete_project_on_source(&mut fst, 1),
        Err(SectorError::ReadOnly)
    ));
}

#[test]
fn project_delete_rejects_invalid_indices_and_last_project() {
    let path = TempPath::new("mutation_delete_project_invalid");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    assert!(matches!(
        delete_project(path.path(), 0),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        delete_project(path.path(), 1),
        Err(SectorError::InvalidMetadata(_))
    ));

    create_project(path.path(), "Second").unwrap();
    assert!(matches!(
        delete_project(path.path(), 99),
        Err(SectorError::InvalidMetadata(_))
    ));
}

#[test]
fn project_delete_rejects_projects_that_still_have_songs() {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../images/longliverec.h24");
    if !fixture.exists() {
        return;
    }
    let path = TempPath::new("mutation_delete_project_songs");
    std::fs::copy(&fixture, path.path()).unwrap();
    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    let index = catalog
        .projects
        .iter()
        .position(|project| !project.songs.is_empty())
        .map(|index| index + 1);
    let Some(index) = index else {
        return;
    };

    assert!(matches!(
        delete_project(path.path(), index),
        Err(SectorError::InvalidMetadata("project still contains songs"))
    ));
}

#[test]
fn creates_empty_song_and_updates_usage_and_superblock() {
    let path = TempPath::new("mutation_create_song");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    assert_eq!(
        create_song(path.path(), 1, "New Song", 48_000, 24).unwrap(),
        1
    );

    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.projects[0].songs.len(), 1);
    let song = &catalog.projects[0].songs[0];
    assert_eq!(song.name, "New Song");
    assert_eq!(song.logical_channels, 24);
    assert_eq!(song.sample_rate, 48_000);
    assert_eq!(song.duration, "00:00:00.00");

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    assert_eq!(superblock.current_songs, 1);
    let drive = DriveInfo::read(&mut fst).unwrap();
    let project_sector = drive
        .project_sectors(superblock.max_projects)
        .next()
        .unwrap();
    let project = ProjectInfo::read(&mut fst, project_sector).unwrap();
    assert_eq!(project.song_count, 1);
    let song_sector = project
        .song_sectors(superblock.max_songs_per_project)
        .next()
        .unwrap();
    assert_eq!(song_sector, superblock.first_song_sector);
    let song = SongEntry::read(&mut fst, song_sector).unwrap();
    assert_eq!(song.name(), "New Song");
    assert_eq!(song.sample_rate, 48_000);
    assert_eq!(song.logical_channels(), 24);
    assert_eq!(song.wamples, 0);
    assert_eq!(song.audio_blocks, 0);
    let allocation = superblock
        .read_file_allocation(&mut fst, song_sector)
        .unwrap();
    assert!(allocation.is_empty());
    let usage = BitTable::read(
        &mut fst,
        superblock.song_usage_start_sector,
        superblock.song_usage_sectors,
    )
    .unwrap();
    assert_eq!(usage.get(0), Some(true));
    assert_eq!(usage.checksum(), 0);
}

#[test]
fn creates_multiple_songs_with_high_sample_rate_geometry() {
    let path = TempPath::new("mutation_create_songs");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    assert_eq!(create_song(path.path(), 1, "First", 48_000, 24).unwrap(), 1);
    assert_eq!(
        create_song(path.path(), 1, "Second", 96_000, 12).unwrap(),
        2
    );

    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    let songs = &catalog.projects[0].songs;
    assert_eq!(songs.len(), 2);
    assert_eq!(songs[1].name, "Second");
    assert_eq!(songs[1].sample_rate, 96_000);
    assert_eq!(songs[1].logical_channels, 12);

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    assert_eq!(superblock.current_songs, 2);
    let drive = DriveInfo::read(&mut fst).unwrap();
    let project_sector = drive
        .project_sectors(superblock.max_projects)
        .next()
        .unwrap();
    let project = ProjectInfo::read(&mut fst, project_sector).unwrap();
    let sectors: Vec<u32> = project
        .song_sectors(superblock.max_songs_per_project)
        .take(2)
        .collect();
    assert_eq!(
        sectors,
        vec![
            superblock.first_song_sector,
            superblock.first_song_sector + superblock.sectors_per_song
        ]
    );
    let usage = BitTable::read(
        &mut fst,
        superblock.song_usage_start_sector,
        superblock.song_usage_sectors,
    )
    .unwrap();
    assert_eq!(usage.get(0), Some(true));
    assert_eq!(usage.get(1), Some(true));
    assert_eq!(usage.checksum(), 0);
}

#[test]
fn song_create_rejects_unsupported_high_rate_track_counts() {
    let path = TempPath::new("mutation_create_song_high_rate");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    assert!(matches!(
        create_song(path.path(), 1, "Too Many", 96_000, 16),
        Err(SectorError::InvalidMetadata(_))
    ));
    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert!(catalog.projects[0].songs.is_empty());
}

#[test]
fn deletes_empty_song_and_shifts_remaining_songs() {
    let path = TempPath::new("mutation_delete_song");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();
    create_song(path.path(), 1, "First", 48_000, 24).unwrap();
    create_song(path.path(), 1, "Second", 48_000, 24).unwrap();

    delete_song(path.path(), 1, 1).unwrap();

    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.projects[0].songs.len(), 1);
    assert_eq!(catalog.projects[0].songs[0].name, "Second");

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    assert_eq!(superblock.current_songs, 1);
    let drive = DriveInfo::read(&mut fst).unwrap();
    let project_sector = drive
        .project_sectors(superblock.max_projects)
        .next()
        .unwrap();
    let project = ProjectInfo::read(&mut fst, project_sector).unwrap();
    assert_eq!(project.song_count, 1);
    assert_eq!(
        project
            .song_sectors(superblock.max_songs_per_project)
            .next(),
        Some(superblock.first_song_sector + superblock.sectors_per_song)
    );
    let usage = BitTable::read(
        &mut fst,
        superblock.song_usage_start_sector,
        superblock.song_usage_sectors,
    )
    .unwrap();
    assert_eq!(usage.get(0), Some(false));
    assert_eq!(usage.get(1), Some(true));
    assert_eq!(usage.checksum(), 0);
}

#[test]
fn song_delete_rejects_songs_that_still_have_audio() {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../images/longliverec.h24");
    if !fixture.exists() {
        return;
    }
    let path = TempPath::new("mutation_delete_song_audio");
    std::fs::copy(&fixture, path.path()).unwrap();
    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    let project_index = catalog
        .projects
        .iter()
        .position(|project| !project.songs.is_empty())
        .map(|index| index + 1);
    let Some(project_index) = project_index else {
        return;
    };

    assert!(matches!(
        delete_song(path.path(), project_index, 1),
        Err(SectorError::InvalidMetadata("song still contains audio"))
    ));
}

#[test]
fn song_create_and_delete_reject_read_only_sources() {
    let path = TempPath::new("mutation_song_read_only");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert!(matches!(
        create_song_on_source(&mut fst, 1, "Nope", 48_000, 24),
        Err(SectorError::ReadOnly)
    ));
    assert!(matches!(
        delete_song_on_source(&mut fst, 1, 1),
        Err(SectorError::ReadOnly)
    ));
}

#[test]
fn song_create_and_delete_reject_invalid_indices() {
    let path = TempPath::new("mutation_song_invalid_indices");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(path.path(), &params, false).unwrap();

    assert!(matches!(
        create_song(path.path(), 0, "Nope", 48_000, 24),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        create_song(path.path(), 99, "Nope", 48_000, 24),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        delete_song(path.path(), 1, 1),
        Err(SectorError::InvalidMetadata(_))
    ));

    create_song(path.path(), 1, "Song", 48_000, 24).unwrap();
    assert!(matches!(
        delete_song(path.path(), 1, 0),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        delete_song(path.path(), 1, 99),
        Err(SectorError::InvalidMetadata(_))
    ));
}

fn song_metadata(
    path: &Path,
    song_index: usize,
) -> (Superblock, SongEntry, FileAllocationTable, BitTable) {
    let source = open_sector_source(path, OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    let drive = DriveInfo::read(&mut fst).unwrap();
    let project_sector = drive
        .project_sectors(superblock.max_projects)
        .next()
        .unwrap();
    let project = ProjectInfo::read(&mut fst, project_sector).unwrap();
    let song_sector = project
        .song_sectors(superblock.max_songs_per_project)
        .nth(song_index - 1)
        .unwrap();
    let song = SongEntry::read(&mut fst, song_sector).unwrap();
    let allocation = superblock
        .read_file_allocation(&mut fst, song_sector)
        .unwrap();
    let usage = BitTable::read(
        &mut fst,
        superblock.drive_usage_start_sector,
        superblock.drive_usage_sectors,
    )
    .unwrap();
    (superblock, song, allocation, usage)
}

#[test]
fn grows_empty_song_and_updates_allocation_and_usage() {
    let path = TempPath::new("mutation_grow_song");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(path.path(), 1, "Grown", 48_000, 24).unwrap();

    let (superblock, song, _, _) = song_metadata(path.path(), 1);
    assert_eq!(superblock.cluster_count(), 4);
    let wamples_per_block = song
        .wamples_per_block(superblock.audio_block_sectors)
        .unwrap();
    let requested = wamples_per_block + 1;

    assert_eq!(
        set_song_length(path.path(), 1, 1, requested, true).unwrap(),
        requested
    );

    let (superblock, song, allocation, usage) = song_metadata(path.path(), 1);
    assert_eq!(song.wamples, requested);
    assert_eq!(song.audio_blocks, 2);
    assert_eq!(allocation.entries().len(), 1);
    assert_eq!(allocation.entries()[0].start_sector, DATA_AREA_SECTOR);
    assert_eq!(allocation.entries()[0].audio_blocks, 2);
    assert_eq!(usage.get(0), Some(true));
    assert_eq!(usage.get(1), Some(true));
    assert_eq!(usage.get(2), Some(false));
    assert_eq!(usage.checksum(), 0);
    assert_eq!(superblock.free_clusters, 2);
    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.free_clusters, 2);
}

#[test]
fn high_rate_allocation_uses_interlaced_channel_geometry() {
    let path = TempPath::new("mutation_grow_high_rate");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(path.path(), 1, "High Rate", 96_000, 12).unwrap();

    let (superblock, song, _, _) = song_metadata(path.path(), 1);
    assert_eq!(song.physical_channels, 24);
    assert_eq!(song.logical_channels(), 12);
    let wamples_per_block = song
        .wamples_per_block(superblock.audio_block_sectors)
        .unwrap();
    assert_eq!(
        song.required_audio_blocks(wamples_per_block * 2, superblock.audio_block_sectors)
            .unwrap(),
        2
    );

    assert_eq!(
        set_song_length(path.path(), 1, 1, wamples_per_block * 2, true).unwrap(),
        wamples_per_block * 2
    );
    let (_, song, allocation, _) = song_metadata(path.path(), 1);
    assert_eq!(song.audio_blocks, 2);
    assert_eq!(allocation.total_audio_blocks(), 2);
}

#[test]
fn silence_flag_controls_returned_song_length() {
    let path = TempPath::new("mutation_live_recovery_length");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(path.path(), 1, "First", 48_000, 24).unwrap();
    create_song(path.path(), 1, "Second", 48_000, 24).unwrap();

    let (superblock, song, _, _) = song_metadata(path.path(), 1);
    let wamples_per_block = song
        .wamples_per_block(superblock.audio_block_sectors)
        .unwrap();
    assert_eq!(
        set_song_length(path.path(), 1, 1, 1, false).unwrap(),
        wamples_per_block
    );
    assert_eq!(set_song_length(path.path(), 1, 2, 1, true).unwrap(), 1);

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let drive = DriveInfo::read(&mut fst).unwrap();
    let project_sector = drive.project_sectors(99).next().unwrap();
    let project = ProjectInfo::read(&mut fst, project_sector).unwrap();
    let sectors: Vec<u32> = project.song_sectors(99).take(2).collect();
    assert_eq!(
        SongEntry::read(&mut fst, sectors[0]).unwrap().wamples,
        wamples_per_block
    );
    assert_eq!(SongEntry::read(&mut fst, sectors[1]).unwrap().wamples, 1);
}

#[test]
fn silencing_new_cluster_writes_zeroes_without_word_swapping() {
    let path = TempPath::new("mutation_silence_cluster");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    create_song(path.path(), 1, "Silent", 48_000, 24).unwrap();

    let mut raw = open_sector_source(path.path(), OpenMode::ReadWrite).unwrap();
    let mut marker = vec![0xffu8; SECTOR_SIZE];
    raw.write_sectors(DATA_AREA_SECTOR as u64, &marker).unwrap();
    drop(raw);

    set_song_length(path.path(), 1, 1, 1, true).unwrap();

    let mut raw = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    marker.fill(0);
    raw.read_sectors(DATA_AREA_SECTOR as u64, &mut marker)
        .unwrap();
    assert!(marker.iter().all(|byte| *byte == 0));
}

#[test]
fn song_lengthening_rejects_shrinking_and_zero_length() {
    let path = TempPath::new("mutation_shrink_song");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    create_song(path.path(), 1, "No Shrink", 48_000, 24).unwrap();

    set_song_length(path.path(), 1, 1, 10, true).unwrap();
    assert!(matches!(
        set_song_length(path.path(), 1, 1, 5, true),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_length(path.path(), 1, 1, 0, true),
        Err(SectorError::InvalidMetadata(_))
    ));

    let (_, song, allocation, _) = song_metadata(path.path(), 1);
    assert_eq!(song.wamples, 10);
    assert_eq!(song.audio_blocks, 1);
    assert_eq!(allocation.total_audio_blocks(), 1);
}

#[test]
fn song_lengthening_rejects_out_of_space_without_writes() {
    let path = TempPath::new("mutation_no_space");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    create_song(path.path(), 1, "First", 48_000, 24).unwrap();
    create_song(path.path(), 1, "Second", 48_000, 24).unwrap();

    set_song_length(path.path(), 1, 1, 1, true).unwrap();
    assert!(matches!(
        set_song_length(path.path(), 1, 2, 1, true),
        Err(SectorError::InvalidMetadata(
            "drive has no free audio clusters"
        ))
    ));

    let (superblock, song, allocation, usage) = song_metadata(path.path(), 2);
    assert_eq!(song.wamples, 0);
    assert_eq!(song.audio_blocks, 0);
    assert!(allocation.is_empty());
    assert_eq!(usage.get(0), Some(true));
    assert_eq!(usage.get(1), Some(true));
    assert_eq!(usage.checksum(), 0);
    assert_eq!(superblock.free_clusters, 0);
}

#[test]
fn song_lengthening_rejects_read_only_and_invalid_indices() {
    let path = TempPath::new("mutation_lengthen_invalid");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    create_song(path.path(), 1, "Song", 48_000, 24).unwrap();

    assert!(matches!(
        set_song_length(path.path(), 0, 1, 1, true),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_length(path.path(), 1, 0, 1, true),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_length(path.path(), 99, 1, 1, true),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_song_length(path.path(), 1, 99, 1, true),
        Err(SectorError::InvalidMetadata(_))
    ));

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert!(matches!(
        set_song_length_on_source(&mut fst, 1, 1, 1, true),
        Err(SectorError::ReadOnly)
    ));
}

fn set_cluster_used(path: &Path, cluster: u32, used: bool) {
    let source = open_sector_source(path, OpenMode::ReadWrite).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    let mut usage = BitTable::read(
        &mut fst,
        superblock.drive_usage_start_sector,
        superblock.drive_usage_sectors,
    )
    .unwrap();
    assert_eq!(usage.set(cluster as usize, used), Some(!used));
    write_drive_usage(&mut fst, &superblock, &usage).unwrap();
}

#[test]
fn finds_orphan_clusters_marked_in_usage_but_not_allocated() {
    let path = TempPath::new("mutation_orphan_detect");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(path.path(), 1, "Orphaned", 48_000, 24).unwrap();

    let (superblock, song, _, _) = song_metadata(path.path(), 1);
    let wamples_per_block = song
        .wamples_per_block(superblock.audio_block_sectors)
        .unwrap();
    set_song_length(path.path(), 1, 1, wamples_per_block + 1, true).unwrap();
    assert!(find_orphan_clusters(path.path()).unwrap().is_empty());

    set_cluster_used(path.path(), 2, true);
    assert_eq!(find_orphan_clusters(path.path()).unwrap(), vec![2]);
}

#[test]
fn appends_orphan_clusters_without_changing_usage() {
    let path = TempPath::new("mutation_orphan_append");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(path.path(), 1, "Orphaned", 48_000, 24).unwrap();

    let (superblock, song, _, _) = song_metadata(path.path(), 1);
    let wamples_per_block = song
        .wamples_per_block(superblock.audio_block_sectors)
        .unwrap();
    set_song_length(path.path(), 1, 1, wamples_per_block + 1, true).unwrap();
    set_cluster_used(path.path(), 2, true);

    let before = song_metadata(path.path(), 1);
    assert_eq!(before.2.len(), 1);
    assert_eq!(before.0.free_clusters, 1);

    assert_eq!(recover_orphan_clusters(path.path(), 1, 1).unwrap(), 1);

    let after = song_metadata(path.path(), 1);
    assert_eq!(after.2.len(), 2);
    assert_eq!(
        after.2.entries()[1].start_sector,
        after.0.data_area_sector + 2 * after.0.cluster_size_sectors() as u32
    );
    assert_eq!(
        after.2.entries()[1].audio_blocks,
        after.0.audio_blocks_per_cluster
    );
    assert_eq!(
        after.1.audio_blocks,
        before.1.audio_blocks + after.0.audio_blocks_per_cluster
    );
    assert_eq!(
        after.1.wamples,
        u64::from(after.1.audio_blocks)
            .checked_mul(u64::from(wamples_per_block))
            .unwrap() as u32
    );
    assert!(after.3.get(2) == Some(true));
    assert_eq!(after.0.free_clusters, before.0.free_clusters);
    assert!(DriveUsageTable::from_bits(after.3.clone()).checksum_valid());
    assert!(find_orphan_clusters(path.path()).unwrap().is_empty());
}

#[test]
fn orphan_recovery_rejects_read_only_sources_and_invalid_indices() {
    let path = TempPath::new("mutation_orphan_validation");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(path.path(), 1, "Orphaned", 48_000, 24).unwrap();
    set_cluster_used(path.path(), 2, true);

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    assert_eq!(find_orphan_clusters_on_source(&mut fst).unwrap(), vec![2]);
    assert!(matches!(
        recover_orphan_clusters_on_source(&mut fst, 1, 1),
        Err(SectorError::ReadOnly)
    ));
    assert!(matches!(
        recover_orphan_clusters(path.path(), 0, 1),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        recover_orphan_clusters(path.path(), 1, 0),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        recover_orphan_clusters(path.path(), 99, 1),
        Err(SectorError::InvalidMetadata(_))
    ));

    let clean = TempPath::new("mutation_orphan_clean");
    create_smart_hd24_image(clean.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(clean.path(), 1, "Clean", 48_000, 24).unwrap();
    assert_eq!(recover_orphan_clusters(clean.path(), 1, 1).unwrap(), 0);
}

#[test]
fn volume_rename_updates_backup_and_keeps_checksum_valid() {
    let path = TempPath::new("mutation_backup_volume");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();

    set_volume_name(path.path(), "Backed Up").unwrap();

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut check = source;
    assert!(commit_ok_sectors(&mut check, &[1], false).unwrap());

    let mut fst = WordSwapSource::new(check);
    let mut allocation = [0u8; 5 * SECTOR_SIZE];
    fst.read_sectors(121, &mut allocation).unwrap();
    assert!(metadata_block_checksum_valid(&allocation));
}

#[test]
fn setting_last_project_writes_pointer_and_backup() {
    let path = TempPath::new("mutation_last_project");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    create_project(path.path(), "Second").unwrap();

    set_last_project(path.path(), 1).unwrap();

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut check = source;
    assert!(commit_ok_sectors(&mut check, &[1], false).unwrap());
    let mut fst = WordSwapSource::new(check);
    let drive = DriveInfo::read(&mut fst).unwrap();
    assert_eq!(drive.last_project_sector, FIRST_PROJECT_SECTOR);
}

#[test]
fn setting_last_song_writes_pointer_and_backup() {
    let path = TempPath::new("mutation_last_song");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    create_song(path.path(), 1, "First", 48_000, 2).unwrap();
    create_song(path.path(), 1, "Second", 48_000, 2).unwrap();
    set_last_song(path.path(), 1, 1).unwrap();

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    let project_sector = DriveInfo::read(&mut fst)
        .unwrap()
        .project_sectors(superblock.max_projects)
        .next()
        .unwrap();
    let project = ProjectInfo::read(&mut fst, project_sector).unwrap();
    let second_sector = project
        .song_sectors(superblock.max_songs_per_project)
        .nth(1)
        .unwrap();
    assert_ne!(project.last_song_sector, second_sector);
    drop(fst);

    set_last_song(path.path(), 1, 2).unwrap();

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut check = source;
    assert!(commit_ok_sectors(&mut check, &[project_sector], false).unwrap());
    let mut fst = WordSwapSource::new(check);
    let project = ProjectInfo::read(&mut fst, project_sector).unwrap();
    assert_eq!(project.last_song_sector, second_sector);
}

#[test]
fn last_selection_rejects_invalid_indexes_and_read_only_sources() {
    let path = TempPath::new("mutation_last_selection_invalid");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    create_song(path.path(), 1, "Song", 48_000, 2).unwrap();
    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);

    assert!(matches!(
        set_last_project_on_source(&mut fst, 0),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_last_project(path.path(), 999),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_last_song_on_source(&mut fst, 1, 0),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_last_song(path.path(), 1, 999),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        set_last_project_on_source(&mut fst, 1),
        Err(SectorError::ReadOnly)
    ));
    assert!(matches!(
        set_last_song_on_source(&mut fst, 1, 1),
        Err(SectorError::ReadOnly)
    ));
}

#[test]
fn create_song_mirrors_song_blocks_and_keeps_checksums_valid() {
    let path = TempPath::new("mutation_backup_song");
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    assert_eq!(create_song(path.path(), 1, "Song", 48_000, 2).unwrap(), 1);

    let source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    let mut check = source;
    let dirty = [0, 2, 5, 20, 119, 121];
    assert!(commit_ok_sectors(&mut check, &dirty, false).unwrap());

    let mut fst = WordSwapSource::new(check);
    let mut song = [0u8; 2 * SECTOR_SIZE];
    fst.read_sectors(119, &mut song).unwrap();
    assert!(metadata_block_checksum_valid(&song));

    let mut allocation = [0u8; 5 * SECTOR_SIZE];
    fst.read_sectors(121, &mut allocation).unwrap();
    assert!(metadata_block_checksum_valid(&allocation));
}

#[test]
fn recording_commit_writes_admin_mirrors_and_releases_tail_clusters() {
    let path = TempPath::new("mutation_commit_recording");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(path.path(), 1, "Take", 48_000, 2).unwrap();

    let (superblock, song, _, _) = song_metadata(path.path(), 1);
    let wamples_per_block = song
        .wamples_per_block(superblock.audio_block_sectors)
        .unwrap();
    let reserved = plan_recording_clusters(path.path(), 1, 1, wamples_per_block * 2).unwrap();
    assert_eq!(reserved, vec![0, 1]);

    let commit = commit_recording(path.path(), 1, 1, true, wamples_per_block, &reserved).unwrap();
    assert_eq!(commit.final_wamples, wamples_per_block);
    assert_eq!(commit.used_clusters, vec![0]);
    assert_eq!(commit.released_clusters, vec![1]);

    let (superblock, song, allocation, usage) = song_metadata(path.path(), 1);
    assert_eq!(song.wamples, wamples_per_block);
    assert_eq!(song.audio_blocks, 1);
    assert_eq!(allocation.entries().len(), 1);
    assert_eq!(allocation.entries()[0].audio_blocks, 1);
    assert_eq!(usage.get(0), Some(true));
    assert_eq!(usage.get(1), Some(false));
    assert_eq!(usage.checksum(), 0);
    assert_eq!(superblock.free_clusters, 3);
    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.free_clusters, 3);

    let mut source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();
    assert!(commit_ok_sectors(&mut source, &[0], true).unwrap());
}

#[test]
fn recording_commit_extends_song_length_on_later_passes() {
    let path = TempPath::new("mutation_commit_overdub");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(path.path(), 1, "Take", 48_000, 2).unwrap();

    let (superblock, song, _, _) = song_metadata(path.path(), 1);
    let wamples_per_block = song
        .wamples_per_block(superblock.audio_block_sectors)
        .unwrap();
    let first_reserved = plan_recording_clusters(path.path(), 1, 1, wamples_per_block).unwrap();
    commit_recording(path.path(), 1, 1, true, wamples_per_block, &first_reserved).unwrap();

    let commit = commit_recording(path.path(), 1, 1, false, wamples_per_block * 2, &[1]).unwrap();

    assert_eq!(commit.final_wamples, wamples_per_block * 2);
    assert_eq!(commit.used_clusters, vec![1]);
    assert!(commit.released_clusters.is_empty());

    let (superblock, song, allocation, usage) = song_metadata(path.path(), 1);
    assert_eq!(song.wamples, wamples_per_block * 2);
    assert_eq!(song.audio_blocks, 2);
    assert_eq!(allocation.entries().len(), 2);
    assert_eq!(usage.get(1), Some(true));
    assert_eq!(superblock.free_clusters, 2);
}

#[test]
fn recording_reservations_are_not_reused_until_released() {
    let path = TempPath::new("mutation_reservations");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(path.path(), 1, "Take", 48_000, 2).unwrap();

    let (superblock, song, _, _) = song_metadata(path.path(), 1);
    let wamples_per_block = song
        .wamples_per_block(superblock.audio_block_sectors)
        .unwrap();
    let first = plan_recording_clusters(path.path(), 1, 1, wamples_per_block).unwrap();
    let second = plan_recording_clusters(path.path(), 1, 1, wamples_per_block).unwrap();
    assert_eq!(first, vec![0]);
    assert_eq!(second, vec![1]);

    release_recording_clusters(path.path(), &first);
    let third = plan_recording_clusters(path.path(), 1, 1, wamples_per_block).unwrap();
    assert_eq!(third, vec![0]);
    release_recording_clusters(path.path(), &second);
    release_recording_clusters(path.path(), &third);
}

#[test]
fn recording_commit_persists_punch_locate_edits() {
    let path = TempPath::new("mutation_punch_locate");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 2;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    let song_index = create_song(path.path(), 1, "Take", 48_000, 2).unwrap();

    let (superblock, song, _, _) = song_metadata(path.path(), 1);
    let wamples_per_block = song
        .wamples_per_block(superblock.audio_block_sectors)
        .unwrap();
    let reserved = plan_recording_clusters(path.path(), 1, song_index, wamples_per_block).unwrap();
    let punch_in = 1_200;
    let punch_out = 2_400;

    commit_recording_with_locate_edits(
        path.path(),
        1,
        song_index,
        true,
        wamples_per_block,
        &reserved,
        &[
            LocateEdit {
                index: LOCATE_PUNCH_IN,
                wamples: punch_in,
            },
            LocateEdit {
                index: LOCATE_PUNCH_OUT,
                wamples: punch_out,
            },
        ],
    )
    .unwrap();

    let (_, updated, _, _) = song_metadata(path.path(), 1);
    assert_eq!(
        updated.locate_point(LOCATE_PUNCH_IN).unwrap().timecode,
        punch_in
    );
    assert_eq!(
        updated.locate_point(LOCATE_PUNCH_OUT).unwrap().timecode,
        punch_out
    );
    assert_eq!(updated.wamples, wamples_per_block);
}

#[test]
fn prepare_song_for_copy_frees_old_clusters_and_allocates_new() {
    let path = TempPath::new("mutation_prepare_copy");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(path.path(), 1, "Copy Target", 48_000, 24).unwrap();
    let (superblock, song, _, _) = song_metadata(path.path(), 1);
    let wamples_per_block = song
        .wamples_per_block(superblock.audio_block_sectors)
        .unwrap();
    set_song_length(path.path(), 1, 1, wamples_per_block * 2, true).unwrap();

    prepare_song_for_copy(path.path(), 1, 1, wamples_per_block).unwrap();

    let (superblock, song, allocation, usage) = song_metadata(path.path(), 1);
    assert_eq!(song.wamples, wamples_per_block);
    assert_eq!(song.audio_blocks, 1);
    assert_eq!(allocation.total_audio_blocks(), 1);
    assert_eq!(usage.checksum(), 0);
    let used = (0..superblock.cluster_count())
        .filter(|cluster| usage.get(*cluster as usize) == Some(true))
        .count();
    assert_eq!(used, 1);
    assert_eq!(superblock.free_clusters, 3);
}

#[test]
fn prepare_song_for_copy_to_zero_releases_every_cluster() {
    let path = TempPath::new("mutation_prepare_copy_zero");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(path.path(), 1, "Copy Target", 48_000, 24).unwrap();
    let (superblock, song, _, _) = song_metadata(path.path(), 1);
    let wamples_per_block = song
        .wamples_per_block(superblock.audio_block_sectors)
        .unwrap();
    set_song_length(path.path(), 1, 1, wamples_per_block * 2, true).unwrap();

    prepare_song_for_copy(path.path(), 1, 1, 0).unwrap();

    let (superblock, song, allocation, usage) = song_metadata(path.path(), 1);
    assert_eq!(song.wamples, 0);
    assert_eq!(song.audio_blocks, 0);
    assert!(allocation.is_empty());
    assert_eq!(usage.checksum(), 0);
    let used = (0..superblock.cluster_count())
        .filter(|cluster| usage.get(*cluster as usize) == Some(true))
        .count();
    assert_eq!(used, 0);
    assert_eq!(superblock.free_clusters, 4);
}

#[test]
fn prepare_song_for_copy_reallocates_a_full_length_song() {
    let path = TempPath::new("mutation_prepare_copy_repeat");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    create_song(path.path(), 1, "Copy Target", 48_000, 24).unwrap();
    let (superblock, song, _, _) = song_metadata(path.path(), 1);
    let wamples_per_block = song
        .wamples_per_block(superblock.audio_block_sectors)
        .unwrap();
    set_song_length(path.path(), 1, 1, wamples_per_block * 2, true).unwrap();

    prepare_song_for_copy(path.path(), 1, 1, wamples_per_block * 2).unwrap();

    let (_, song, allocation, usage) = song_metadata(path.path(), 1);
    assert_eq!(song.wamples, wamples_per_block * 2);
    assert_eq!(song.audio_blocks, 2);
    assert_eq!(allocation.total_audio_blocks(), 2);
    assert_eq!(usage.checksum(), 0);
}
