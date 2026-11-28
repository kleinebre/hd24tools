//! ADAT FST file system metadata layer.

mod bit_table;
mod bytes;
pub mod checksum;
pub mod commit;
mod drive_info;
mod file_allocation;
mod locate_points;
mod project_info;
mod song_entry;
mod superblock;
mod swap;
mod usage;

use crate::error::SectorError;
use crate::sector::SectorSource;

pub use bit_table::BitTable;
pub use drive_info::{
    DRIVE_INFO_SECTOR, DRIVE_LAST_PROJECT_OFFSET, DRIVE_PROJECT_COUNT_OFFSET,
    DRIVE_PROJECT_LIST_OFFSET, DriveInfo, MAX_PROJECT_ENTRIES, VOLUME_OFFSET,
};
pub use file_allocation::{
    ALLOCATION_ENTRY_BYTES, DEFAULT_ALLOCATION_SECTORS, FileAllocationEntry, FileAllocationTable,
};
pub use locate_points::{
    LOCATE_EDIT_IN, LOCATE_EDIT_OUT, LOCATE_LOOP_END, LOCATE_LOOP_START, LOCATE_NAME_LEN,
    LOCATE_POINT_BYTES, LOCATE_POINT_COUNT, LOCATE_POINTS_OFFSET, LOCATE_PUNCH_IN,
    LOCATE_PUNCH_OUT, LOCATE_SONG_START, LocatePoint,
};
pub use project_info::{
    MAX_SONGS_PER_PROJECT, PROJECT_INFO_SECTORS, PROJECT_LAST_SONG_OFFSET, PROJECT_LONG_NAME_LEN,
    PROJECT_LONG_NAME_OFFSET, PROJECT_SONG_COUNT_OFFSET, PROJECT_SONG_LIST_OFFSET, ProjectInfo,
};
pub(crate) use song_entry::{
    AUDIO_BLOCKS_OFFSET, SAMPLE_RATE_OFFSET, SONG_LENGTH_OFFSET, TRACK_SLIP_OFFSET,
    WRITE_PROTECT_BIT, WRITE_PROTECT_OFFSET, build_empty_song,
};
pub use song_entry::{
    MAX_AUDIO_BLOCKS, SONG_INFO_BYTES, SONG_INFO_SECTORS, SONG_LONG_NAME_OFFSET, SONG_MAX_TRACKS,
    SONG_SHORT_NAME_OFFSET, SongEntry, TRACK_SLIP_LIMIT_MS, physical_track_slot, track_slip_limit,
    track_slip_rate,
};
pub use superblock::{
    SUPERBLOCK_CURRENT_SONGS_OFFSET, SUPERBLOCK_FREE_CLUSTERS_OFFSET, SUPERBLOCK_MAGIC,
    SUPERBLOCK_SIGNATURE, Superblock,
};
pub use swap::{WordSwapSource, swap_words_in_place};
pub use usage::{DriveUsageTable, SongEntryUsageTable};

impl Superblock {
    /// Read the drive info block (sector 1) from an editable source.
    pub fn read_drive_info(
        &self,
        source: &mut impl SectorSource,
    ) -> Result<DriveInfo, SectorError> {
        DriveInfo::read(source)
    }

    /// Read the song entry usage table using this superblock's geometry.
    pub fn read_song_usage(
        &self,
        source: &mut impl SectorSource,
    ) -> Result<SongEntryUsageTable, SectorError> {
        SongEntryUsageTable::read(
            source,
            self.song_usage_start_sector,
            self.song_usage_sectors,
        )
    }

    /// Read the drive usage table using this superblock's geometry.
    pub fn read_drive_usage(
        &self,
        source: &mut impl SectorSource,
    ) -> Result<DriveUsageTable, SectorError> {
        DriveUsageTable::read(
            source,
            self.drive_usage_start_sector,
            self.drive_usage_sectors,
        )
    }

    /// Sector number of the first completely free allocation cluster.
    ///
    /// `start_cluster` is word-aligned internally, matching the HD24
    /// allocator's search over 32-cluster usage words.
    pub fn next_free_sector(&self, usage: &DriveUsageTable, start_cluster: u32) -> Option<u64> {
        let cluster = usage.next_free_cluster(start_cluster)?;
        self.cluster_size_sectors()
            .checked_mul(cluster as u64)?
            .checked_add(self.data_area_sector as u64)
    }

    /// Read a project info entry.
    pub fn read_project_info(
        &self,
        source: &mut impl SectorSource,
        sector: u32,
    ) -> Result<ProjectInfo, SectorError> {
        ProjectInfo::read(source, sector)
    }

    /// Read a song entry's metadata.
    pub fn read_song_entry(
        &self,
        source: &mut impl SectorSource,
        start_sector: u32,
    ) -> Result<SongEntry, SectorError> {
        SongEntry::read(source, start_sector)
    }

    /// Read a song's file allocation table using this superblock's geometry.
    pub fn read_file_allocation(
        &self,
        source: &mut impl SectorSource,
        song_start_sector: u32,
    ) -> Result<FileAllocationTable, SectorError> {
        let start_sector = song_start_sector
            .checked_add(self.song_entry_sectors)
            .ok_or(SectorError::InvalidMetadata(
                "allocation table start overflows",
            ))?;
        FileAllocationTable::read(source, start_sector, self.song_alloc_sectors)
    }
}
