use crate::error::SectorError;
use crate::fst::bytes::{legacy_name, name_to_string, read_u32_be};
use crate::sector::{SECTOR_SIZE, SectorSource};

/// Number of sectors occupied by a project info entry.
pub const PROJECT_INFO_SECTORS: u32 = 1;
/// Maximum number of songs stored in a project entry.
pub const MAX_SONGS_PER_PROJECT: usize = 99;
/// Offset of the long project name.
pub const PROJECT_LONG_NAME_OFFSET: usize = 0x1b8;
/// Length of the long project name.
pub const PROJECT_LONG_NAME_LEN: usize = 64;

/// Offset of the song count word.
pub const PROJECT_SONG_COUNT_OFFSET: usize = 0x0c;
/// Offset of the last-song sector pointer.
pub const PROJECT_LAST_SONG_OFFSET: usize = 0x10;
/// Offset of the song sector pointer list.
pub const PROJECT_SONG_LIST_OFFSET: usize = 0x20;
const SHORT_NAME_TAIL_OFFSET: usize = 0x0a;

/// Parsed project info entry (one sector per project).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInfo {
    /// Short, obsolete project name.
    pub short_name: [u8; 8],
    /// Two trailing short-name characters used by FST 1.0.
    pub short_name_tail: [u8; 2],
    /// Number of songs in use in this project.
    pub song_count: u32,
    /// Sector pointer to the last accessed song entry.
    pub last_song_sector: u32,
    /// Sector pointers to all song entries in this project.
    pub song_sectors: [u32; MAX_SONGS_PER_PROJECT],
    /// Long project name, null terminated when shorter than 64 bytes.
    pub long_name: [u8; PROJECT_LONG_NAME_LEN],
}

impl ProjectInfo {
    /// Parse an editable (word-swapped) project info sector.
    pub fn parse(sector: &[u8; SECTOR_SIZE]) -> Self {
        let mut short_name = [0u8; 8];
        short_name.copy_from_slice(&sector[0..8]);

        let mut long_name = [0u8; PROJECT_LONG_NAME_LEN];
        long_name.copy_from_slice(
            &sector[PROJECT_LONG_NAME_OFFSET..PROJECT_LONG_NAME_OFFSET + PROJECT_LONG_NAME_LEN],
        );

        let mut song_sectors = [0u32; MAX_SONGS_PER_PROJECT];
        for (index, slot) in song_sectors.iter_mut().enumerate() {
            *slot = read_u32_be(sector, PROJECT_SONG_LIST_OFFSET + index * 4);
        }

        Self {
            short_name,
            short_name_tail: [
                sector[SHORT_NAME_TAIL_OFFSET],
                sector[SHORT_NAME_TAIL_OFFSET + 1],
            ],
            song_count: read_u32_be(sector, PROJECT_SONG_COUNT_OFFSET),
            last_song_sector: read_u32_be(sector, PROJECT_LAST_SONG_OFFSET),
            song_sectors,
            long_name,
        }
    }

    /// Read and parse a project info entry from an editable source.
    pub fn read(source: &mut impl SectorSource, sector: u32) -> Result<Self, SectorError> {
        let mut buffer = [0u8; SECTOR_SIZE];
        source.read_sector(sector as u64, &mut buffer)?;
        Ok(Self::parse(&buffer))
    }

    /// Long project name as a lossy UTF-8 string.
    pub fn long_name(&self) -> String {
        name_to_string(&self.long_name)
    }

    /// Short, obsolete project name as a lossy UTF-8 string.
    pub fn short_name(&self) -> String {
        legacy_name(&self.short_name, &self.short_name_tail)
    }

    /// Long project name, falling back to the short name when empty.
    pub fn name(&self) -> String {
        let long = self.long_name();
        if long.is_empty() {
            self.short_name()
        } else {
            long
        }
    }

    /// Song sector pointers, limited to `max_songs`.
    pub fn song_sectors(&self, max_songs: u32) -> impl Iterator<Item = u32> + '_ {
        self.song_sectors.iter().copied().take(max_songs as usize)
    }

    /// Non-zero song sector pointers, limited to `max_songs`.
    pub fn active_song_sectors(&self, max_songs: u32) -> impl Iterator<Item = u32> + '_ {
        self.song_sectors(max_songs).filter(|sector| *sector != 0)
    }

    /// One-based id of the last accessed song, matching C++ `lastsongid`.
    ///
    /// A zero pointer means no selection. An unknown pointer falls back to song
    /// one when the project has any song slots.
    pub fn last_song_id(&self, max_songs: u32) -> Option<usize> {
        if self.last_song_sector == 0 {
            return None;
        }
        if let Some(index) = self
            .song_sectors(max_songs)
            .position(|sector| sector == self.last_song_sector)
        {
            return Some(index + 1);
        }
        (max_songs >= 1).then_some(1)
    }
}
