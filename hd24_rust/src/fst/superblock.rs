use crate::error::SectorError;
use crate::fst::bytes::read_u32_be;
use crate::sector::{SECTOR_SIZE, SectorSource};

/// Signature string at the start of an ADAT FST superblock (in editable form).
pub const SUPERBLOCK_MAGIC: &[u8; 8] = b"ADAT FST";
/// Four format signature bytes at offset 0x0c.
pub const SUPERBLOCK_SIGNATURE: [u8; 4] = [0x55, 0xaa, 0xcc, 0x33];
/// Offset of the free-cluster-count word.
pub const SUPERBLOCK_FREE_CLUSTERS_OFFSET: usize = 0x44;
/// Offset of the current-song-count word.
pub const SUPERBLOCK_CURRENT_SONGS_OFFSET: usize = 0x68;

/// Parsed ADAT FST superblock (sector 0).
///
/// All multi-byte values are in the editable (word-swapped) representation, so
/// this should be parsed from a [`crate::fst::WordSwapSource`] view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Superblock {
    /// Version string, e.g. `b"110 "`.
    pub version: [u8; 4],
    /// Format signature (`55 aa cc 33`).
    pub signature: [u8; 4],
    /// Size of an audio block in sectors (typically `0x480`).
    pub audio_block_sectors: u32,
    /// Number of audio blocks per allocation cluster.
    pub audio_blocks_per_cluster: u32,
    /// Sectors occupied by the superblock.
    pub superblock_sectors: u32,
    /// Sectors occupied by the drive info block.
    pub drive_info_sectors: u32,
    /// First sector of the song entry usage table.
    pub song_usage_start_sector: u32,
    /// Number of sectors in the song entry usage table.
    pub song_usage_sectors: u32,
    /// First sector of the drive usage table.
    pub drive_usage_start_sector: u32,
    /// Number of sectors in the drive usage table.
    pub drive_usage_sectors: u32,
    /// Number of cluster words in the allocation table.
    pub allocation_words: u32,
    /// Number of free audio clusters on disk.
    pub free_clusters: u32,
    /// First sector of the project info area.
    pub first_project_sector: u32,
    /// Sectors per project entry.
    pub sectors_per_project: u32,
    /// Maximum number of projects.
    pub max_projects: u32,
    /// Maximum number of songs per project.
    pub max_songs_per_project: u32,
    /// First sector of the song info area.
    pub first_song_sector: u32,
    /// Sectors of song info per entry, excluding allocation info.
    pub song_entry_sectors: u32,
    /// Sectors of allocation info per song entry.
    pub song_alloc_sectors: u32,
    /// Distance in sectors between consecutive song entries.
    pub sectors_per_song: u32,
    /// Current number of songs on disk.
    pub current_songs: u32,
    /// Audio blocks reserved for the undo buffer.
    pub undo_buffer_audio_blocks: u32,
    /// First sector of the audio data area.
    pub data_area_sector: u32,
    /// Number of allocatable sectors on disk.
    pub allocatable_sectors: u32,
    /// Highest sector number on disk.
    pub last_sector: u32,
}

impl Superblock {
    /// Parse an editable (word-swapped) superblock sector.
    pub fn parse(sector: &[u8; SECTOR_SIZE]) -> Result<Self, SectorError> {
        if &sector[0..8] != SUPERBLOCK_MAGIC {
            return Err(SectorError::InvalidSuperblock(
                "missing 'ADAT FST' signature",
            ));
        }

        let signature = [sector[12], sector[13], sector[14], sector[15]];
        if signature != SUPERBLOCK_SIGNATURE {
            return Err(SectorError::InvalidSuperblock(
                "unexpected format signature bytes",
            ));
        }

        let superblock = Self {
            version: [sector[8], sector[9], sector[10], sector[11]],
            signature,
            audio_block_sectors: read_u32_be(sector, 0x10),
            audio_blocks_per_cluster: read_u32_be(sector, 0x14),
            superblock_sectors: read_u32_be(sector, 0x28),
            drive_info_sectors: read_u32_be(sector, 0x2c),
            song_usage_start_sector: read_u32_be(sector, 0x30),
            song_usage_sectors: read_u32_be(sector, 0x34),
            drive_usage_start_sector: read_u32_be(sector, 0x38),
            drive_usage_sectors: read_u32_be(sector, 0x3c),
            allocation_words: read_u32_be(sector, 0x40),
            free_clusters: read_u32_be(sector, 0x44),
            first_project_sector: read_u32_be(sector, 0x48),
            sectors_per_project: read_u32_be(sector, 0x4c),
            max_projects: read_u32_be(sector, 0x50),
            max_songs_per_project: read_u32_be(sector, 0x54),
            first_song_sector: read_u32_be(sector, 0x58),
            song_entry_sectors: read_u32_be(sector, 0x5c),
            song_alloc_sectors: read_u32_be(sector, 0x60),
            sectors_per_song: read_u32_be(sector, 0x64),
            current_songs: read_u32_be(sector, 0x68),
            undo_buffer_audio_blocks: read_u32_be(sector, 0x78),
            data_area_sector: read_u32_be(sector, 0x7c),
            allocatable_sectors: read_u32_be(sector, 0x80),
            last_sector: read_u32_be(sector, 0x84),
        };

        if superblock.audio_block_sectors == 0 {
            return Err(SectorError::InvalidSuperblock("audio block size is zero"));
        }
        if superblock.audio_blocks_per_cluster == 0 {
            return Err(SectorError::InvalidSuperblock(
                "audio blocks per cluster is zero",
            ));
        }

        Ok(superblock)
    }

    /// Read and parse the superblock from an editable (word-swapped) source.
    pub fn read(source: &mut impl SectorSource) -> Result<Self, SectorError> {
        let mut sector = [0u8; SECTOR_SIZE];
        source.read_sector(0, &mut sector)?;
        Self::parse(&sector)
    }

    /// Size of an allocation cluster in sectors.
    pub fn cluster_size_sectors(&self) -> u64 {
        self.audio_block_sectors as u64 * self.audio_blocks_per_cluster as u64
    }

    /// Total sectors occupied by one song entry, including allocation info.
    pub fn sectors_per_song_entry(&self) -> u64 {
        self.song_entry_sectors as u64 + self.song_alloc_sectors as u64
    }

    /// Number of allocatable clusters described by this geometry.
    pub fn cluster_count(&self) -> u32 {
        let cluster_size = self.cluster_size_sectors();
        if cluster_size == 0 {
            return 0;
        }
        (u64::from(self.allocatable_sectors) / cluster_size) as u32
    }
}
