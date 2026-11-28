use crate::error::SectorError;
use crate::fst::bytes::read_u32_be;
use crate::sector::{SECTOR_SIZE, SectorSource};

/// Sector containing the drive info block.
pub const DRIVE_INFO_SECTOR: u64 = 1;
/// Number of project sector pointers stored in the drive info block.
pub const MAX_PROJECT_ENTRIES: usize = 102;
/// Offset of the long volume name.
pub const VOLUME_OFFSET: usize = 0x1b8;
/// Offset of the project count word.
pub const DRIVE_PROJECT_COUNT_OFFSET: usize = 0x0c;
/// Offset of the last-project sector pointer.
pub const DRIVE_LAST_PROJECT_OFFSET: usize = 0x10;
/// Offset of the project sector pointer list.
pub const DRIVE_PROJECT_LIST_OFFSET: usize = 0x20;

/// Parsed drive info block (sector 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveInfo {
    /// Short, obsolete volume name.
    pub short_volume: [u8; 8],
    /// Number of projects currently in use.
    pub project_count: u32,
    /// Sector pointer to the last active project.
    pub last_project_sector: u32,
    /// Sector pointers to all project entries.
    pub project_sectors: [u32; MAX_PROJECT_ENTRIES],
    /// Long volume name, null terminated when shorter than 64 bytes.
    pub volume: [u8; 64],
}

impl DriveInfo {
    /// Parse an editable (word-swapped) drive info sector.
    pub fn parse(sector: &[u8; SECTOR_SIZE]) -> Self {
        let mut short_volume = [0u8; 8];
        short_volume.copy_from_slice(&sector[0..8]);

        let mut volume = [0u8; 64];
        volume.copy_from_slice(&sector[VOLUME_OFFSET..VOLUME_OFFSET + 64]);

        let mut project_sectors = [0u32; MAX_PROJECT_ENTRIES];
        for (index, slot) in project_sectors.iter_mut().enumerate() {
            *slot = read_u32_be(sector, 0x20 + index * 4);
        }

        Self {
            short_volume,
            project_count: read_u32_be(sector, 0x0c),
            last_project_sector: read_u32_be(sector, 0x10),
            project_sectors,
            volume,
        }
    }

    /// Read and parse the drive info block from an editable source.
    pub fn read(source: &mut impl SectorSource) -> Result<Self, SectorError> {
        let mut sector = [0u8; SECTOR_SIZE];
        source.read_sector(DRIVE_INFO_SECTOR, &mut sector)?;
        Ok(Self::parse(&sector))
    }

    /// Long volume name as a lossy UTF-8 string.
    pub fn volume_name(&self) -> String {
        name_to_string(&self.volume)
    }

    /// Short, obsolete volume name as a lossy UTF-8 string.
    pub fn short_volume_name(&self) -> String {
        name_to_string(&self.short_volume)
    }

    /// Project sector pointers, limited to `max_projects`.
    pub fn project_sectors(&self, max_projects: u32) -> impl Iterator<Item = u32> + '_ {
        self.project_sectors
            .iter()
            .copied()
            .take(max_projects as usize)
    }

    /// Non-zero project sector pointers, limited to `max_projects`.
    pub fn active_project_sectors(&self, max_projects: u32) -> impl Iterator<Item = u32> + '_ {
        self.project_sectors(max_projects)
            .filter(|sector| *sector != 0)
    }

    /// Zero-based index of the last active project, matching C++ `lastprojectid`.
    ///
    /// A zero pointer means no selection. An unknown pointer falls back to the
    /// first project when the drive has any project slots.
    pub fn last_project_index(&self, max_projects: u32) -> Option<usize> {
        if self.last_project_sector == 0 {
            return None;
        }
        if let Some(index) = self
            .project_sectors(max_projects)
            .position(|sector| sector == self.last_project_sector)
        {
            return Some(index);
        }
        (max_projects >= 1).then_some(0)
    }
}

fn name_to_string(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).to_string()
}
