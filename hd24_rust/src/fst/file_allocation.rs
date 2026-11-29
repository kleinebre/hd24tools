use crate::error::SectorError;
use crate::fst::bytes::read_u32_be;
use crate::sector::{SECTOR_SIZE, SectorSource};

/// Size of one file allocation entry.
pub const ALLOCATION_ENTRY_BYTES: usize = 8;
/// Default number of sectors holding a song's allocation table.
pub const DEFAULT_ALLOCATION_SECTORS: u32 = 5;

/// One contiguous run of audio blocks belonging to a song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileAllocationEntry {
    /// Starting sector of the run.
    pub start_sector: u32,
    /// Number of audio blocks in the run.
    pub audio_blocks: u32,
}

/// A song's file allocation table.
///
/// Entries are read until the first entry whose start sector is zero. Each
/// entry describes a contiguous run of audio blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAllocationTable {
    entries: Vec<FileAllocationEntry>,
    capacity: usize,
}

impl FileAllocationTable {
    /// Parse an editable (word-swapped) allocation table.
    pub fn parse(buffer: &[u8]) -> Self {
        let capacity = buffer.len() / ALLOCATION_ENTRY_BYTES;
        let mut entries = Vec::new();

        for index in 0..capacity {
            let offset = index * ALLOCATION_ENTRY_BYTES;
            let start_sector = read_u32_be(buffer, offset);
            if start_sector == 0 {
                break;
            }
            entries.push(FileAllocationEntry {
                start_sector,
                audio_blocks: read_u32_be(buffer, offset + 4),
            });
        }

        Self { entries, capacity }
    }

    /// Read an allocation table from an editable source.
    pub fn read(
        source: &mut impl SectorSource,
        start_sector: u32,
        sectors: u32,
    ) -> Result<Self, SectorError> {
        if sectors == 0 {
            return Err(SectorError::InvalidMetadata(
                "allocation table has zero sectors",
            ));
        }
        let length =
            (sectors as usize)
                .checked_mul(SECTOR_SIZE)
                .ok_or(SectorError::InvalidMetadata(
                    "allocation table is too large",
                ))?;
        let mut buffer = vec![0u8; length];
        source.read_sectors(start_sector as u64, &mut buffer)?;
        Ok(Self::parse(&buffer))
    }

    pub fn entries(&self) -> &[FileAllocationEntry] {
        &self.entries
    }

    /// Append allocation runs, rejecting tables that would exceed capacity.
    pub fn append(&mut self, runs: &[FileAllocationEntry]) -> Result<(), SectorError> {
        let len =
            self.entries
                .len()
                .checked_add(runs.len())
                .ok_or(SectorError::InvalidMetadata(
                    "allocation entry count overflows",
                ))?;
        if len > self.capacity {
            return Err(SectorError::InvalidMetadata(
                "song allocation table is full",
            ));
        }
        self.entries.extend_from_slice(runs);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Maximum number of entries the table can hold.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Total number of audio blocks described by the used entries.
    pub fn total_audio_blocks(&self) -> u64 {
        self.entries
            .iter()
            .map(|entry| u64::from(entry.audio_blocks))
            .sum()
    }
}
