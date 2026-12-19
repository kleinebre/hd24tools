use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::SectorError;
use crate::format::{FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image};
use crate::fst::commit::{
    FST_AREA_END_SECTOR, FstBlock, backup_start_sector, blocks_for_sectors, commit_ok_sectors,
    commit_sectors, metadata_blocks,
};
use crate::recording::{ADMIN_COMMIT_ORDER, AdminWrite, LocateEdit, RecordingSession};
use crate::sector::{SECTOR_SIZE, SectorSource};
use crate::{OpenMode, open_sector_source};

static NEXT_PATH: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new() -> Self {
        let id = NEXT_PATH.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "hd24_fst_commit_{}_{}.h24",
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
fn metadata_blocks_cover_the_whole_fst_area() {
    let blocks = metadata_blocks();

    assert_eq!(blocks.len(), 19_705);
    assert_eq!(
        blocks[0],
        FstBlock {
            start_sector: 0,
            sector_count: 1
        }
    );
    assert_eq!(
        blocks[1],
        FstBlock {
            start_sector: 1,
            sector_count: 1
        }
    );
    assert_eq!(
        blocks[2],
        FstBlock {
            start_sector: 2,
            sector_count: 3
        }
    );
    assert_eq!(
        blocks[3],
        FstBlock {
            start_sector: 5,
            sector_count: 15
        }
    );
    assert_eq!(
        blocks[4],
        FstBlock {
            start_sector: 20,
            sector_count: 1
        }
    );
    assert_eq!(
        blocks[103],
        FstBlock {
            start_sector: 119,
            sector_count: 2
        }
    );
    assert_eq!(
        blocks[104],
        FstBlock {
            start_sector: 121,
            sector_count: 5
        }
    );

    let total: u32 = blocks.iter().map(|block| block.sector_count).sum();
    assert_eq!(total, FST_AREA_END_SECTOR);
    let last = blocks.last().unwrap();
    assert_eq!(last.start_sector + last.sector_count, FST_AREA_END_SECTOR);
}

#[test]
fn backup_start_sector_matches_cpp_layout() {
    let last = 0x0014_a8ebu32;

    assert_eq!(
        backup_start_sector(
            last,
            FstBlock {
                start_sector: 0,
                sector_count: 1
            }
        ),
        Some(last)
    );
    assert_eq!(
        backup_start_sector(
            last,
            FstBlock {
                start_sector: 1,
                sector_count: 1
            }
        ),
        Some(last - 1)
    );
    assert_eq!(
        backup_start_sector(
            last,
            FstBlock {
                start_sector: 2,
                sector_count: 3
            }
        ),
        Some(last - 4)
    );
    assert_eq!(
        backup_start_sector(
            last,
            FstBlock {
                start_sector: 5,
                sector_count: 15
            }
        ),
        Some(last - 19)
    );
    assert_eq!(
        backup_start_sector(
            last,
            FstBlock {
                start_sector: 20,
                sector_count: 1
            }
        ),
        Some(last - 20)
    );
    assert_eq!(
        backup_start_sector(
            last,
            FstBlock {
                start_sector: 119,
                sector_count: 2
            }
        ),
        Some(last - 120)
    );
    assert_eq!(
        backup_start_sector(
            last,
            FstBlock {
                start_sector: 121,
                sector_count: 5
            }
        ),
        Some(last - 125)
    );
    assert_eq!(
        backup_start_sector(
            0,
            FstBlock {
                start_sector: 0,
                sector_count: 1
            }
        ),
        None
    );
}

#[test]
fn blocks_for_dirty_sectors_maps_song_subblocks() {
    let blocks = blocks_for_sectors(&[0, 1, 2, 5, 20, 119, 121, 125]);

    let starts: Vec<u32> = blocks.iter().map(|block| block.start_sector).collect();
    assert_eq!(starts, [0, 1, 2, 5, 20, 119, 121]);
    assert_eq!(blocks[5].sector_count, 2);
    assert_eq!(blocks[6].sector_count, 5);
}

#[test]
fn commit_sectors_mirrors_metadata_and_verifies() {
    let path = TempPath::new();
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), true).unwrap();
    let mut source = open_sector_source(path.path(), OpenMode::ReadWrite).unwrap();
    let last = u32::try_from(source.sector_count()).unwrap() - 1;
    let block = FstBlock {
        start_sector: 1,
        sector_count: 1,
    };
    let target = backup_start_sector(last, block).unwrap();
    source
        .write_sector(u64::from(target), &[0u8; SECTOR_SIZE])
        .unwrap();

    assert!(!commit_ok_sectors(&mut source, &[1], false).unwrap());

    commit_sectors(&mut source, &[1], false).unwrap();

    assert!(commit_ok_sectors(&mut source, &[1], false).unwrap());
}

#[test]
fn commit_sectors_rejects_read_only_sources() {
    let path = TempPath::new();
    create_smart_hd24_image(path.path(), &FormatParams::new(MIN_TOTAL_SECTORS), true).unwrap();
    let mut source = open_sector_source(path.path(), OpenMode::ReadOnly).unwrap();

    let error = commit_sectors(&mut source, &[1], false).err().unwrap();
    assert!(matches!(error, SectorError::ReadOnly));
}

#[test]
fn recording_admin_writes_stay_pending_until_stop() {
    let mut session = RecordingSession::begin(true, 0);

    session.reserve_cluster(10);
    session.record_wample(0, 3, 100);
    session.mirror_song_wamples(480);

    assert_eq!(
        session.pending_admin_writes(),
        vec![
            AdminWrite::SongEntry,
            AdminWrite::Allocation,
            AdminWrite::DriveUsage
        ]
    );

    session.stage_locate_edit(21, 1_234);
    assert_eq!(
        session.pending_admin_writes(),
        vec![
            AdminWrite::SongEntry,
            AdminWrite::LocatePoints,
            AdminWrite::Allocation,
            AdminWrite::DriveUsage
        ]
    );

    let commit = session.commit();
    assert_eq!(
        commit.admin_writes,
        vec![
            AdminWrite::SongEntry,
            AdminWrite::LocatePoints,
            AdminWrite::Allocation,
            AdminWrite::DriveUsage
        ]
    );
    assert_eq!(
        commit.locate_edits,
        vec![LocateEdit {
            index: 21,
            wamples: 1_234
        }]
    );
}

#[test]
fn stop_commit_drains_audio_before_admin_mirrors() {
    assert_eq!(
        ADMIN_COMMIT_ORDER,
        [
            "audio",
            "song_entry",
            "locate_points",
            "allocation",
            "drive_usage",
            "clear_pending"
        ]
    );

    let commit = RecordingSession::begin(true, 0).commit();
    assert_eq!(commit.audio_blocks_flushed, 0);
}

#[test]
fn recording_commits_extended_length_and_keeps_existing_when_shorter() {
    let mut first = RecordingSession::begin(true, 0);
    first.record_wample(0, 0, 1);
    first.mirror_song_wamples(1_500);
    assert_eq!(first.commit().final_wamples, 1_500);

    let mut overdub = RecordingSession::begin(false, 1_500);
    overdub.record_wample(400, 0, 2);
    overdub.mirror_song_wamples(4_800);
    assert_eq!(overdub.commit().final_wamples, 4_800);

    let mut punch = RecordingSession::begin(false, 1_500);
    punch.record_wample(400, 0, 2);
    punch.mirror_song_wamples(400);
    assert_eq!(punch.commit().final_wamples, 1_500);
}

#[test]
fn tail_cleanup_releases_reservations_beyond_final_playhead() {
    let mut session = RecordingSession::begin(true, 0);
    assert!(session.reserve_cluster(1));
    assert!(session.reserve_cluster(2));
    assert!(session.reserve_cluster(3));
    assert!(session.reserve_cluster(4));
    assert!(session.reserve_cluster(5));

    let released = session.release_clusters_beyond(340, 100);

    assert_eq!(released, vec![5]);
    assert!(session.is_reserved(4));
    assert!(!session.is_reserved(5));
}

#[test]
fn in_flight_clusters_cannot_be_reserved_twice() {
    let mut session = RecordingSession::begin(true, 0);

    assert!(session.reserve_cluster(7));
    assert!(!session.reserve_cluster(7));
    assert!(session.is_reserved(7));
}
