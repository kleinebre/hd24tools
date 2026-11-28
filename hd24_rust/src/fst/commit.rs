use crate::error::SectorError;
use crate::format::{
    DATA_AREA_SECTOR, DRIVE_USAGE_SECTORS, DRIVE_USAGE_START_SECTOR, FIRST_PROJECT_SECTOR,
    FIRST_SONG_SECTOR, MAX_PROJECTS, MAX_SONGS_PER_PROJECT, SECTORS_PER_SONG, SONG_ALLOC_SECTORS,
    SONG_ENTRY_SECTORS, SONG_USAGE_SECTORS, SONG_USAGE_START_SECTOR,
};
use crate::sector::{SECTOR_SIZE, SectorSource};

pub const SUPERBLOCK_SECTOR: u32 = 0;
pub const FST_AREA_END_SECTOR: u32 =
    FIRST_SONG_SECTOR + SECTORS_PER_SONG * MAX_PROJECTS * MAX_SONGS_PER_PROJECT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FstBlock {
    pub start_sector: u32,
    pub sector_count: u32,
}

impl FstBlock {
    pub const fn new(start_sector: u32, sector_count: u32) -> Self {
        Self {
            start_sector,
            sector_count,
        }
    }

    fn contains(self, sector: u32) -> bool {
        sector >= self.start_sector && sector < self.start_sector + self.sector_count
    }
}

pub fn metadata_blocks() -> Vec<FstBlock> {
    let mut blocks = vec![
        FstBlock::new(SUPERBLOCK_SECTOR, 1),
        FstBlock::new(1, 1),
        FstBlock::new(SONG_USAGE_START_SECTOR, SONG_USAGE_SECTORS),
        FstBlock::new(DRIVE_USAGE_START_SECTOR, DRIVE_USAGE_SECTORS),
    ];

    for project in 0..MAX_PROJECTS {
        blocks.push(FstBlock::new(FIRST_PROJECT_SECTOR + project, 1));
    }
    for song in 0..MAX_PROJECTS * MAX_SONGS_PER_PROJECT {
        let start = FIRST_SONG_SECTOR + SECTORS_PER_SONG * song;
        blocks.push(FstBlock::new(start, SONG_ENTRY_SECTORS));
        blocks.push(FstBlock::new(
            start + SONG_ENTRY_SECTORS,
            SONG_ALLOC_SECTORS,
        ));
    }
    blocks
}

pub fn backup_start_sector(last_sector: u32, block: FstBlock) -> Option<u32> {
    let last_source_sector = block
        .sector_count
        .checked_sub(1)
        .and_then(|offset| block.start_sector.checked_add(offset))?;
    let start = last_sector.checked_sub(last_source_sector)?;
    (start >= DATA_AREA_SECTOR).then_some(start)
}

pub fn blocks_for_sectors(dirty_sectors: &[u32]) -> Vec<FstBlock> {
    metadata_blocks()
        .into_iter()
        .filter(|block| dirty_sectors.iter().any(|sector| block.contains(*sector)))
        .collect()
}

pub fn commit_sectors<S: SectorSource>(
    source: &mut S,
    dirty_sectors: &[u32],
    full: bool,
) -> Result<(), SectorError> {
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }
    let last_sector = last_sector(source)?;
    let blocks = if full {
        metadata_blocks()
    } else {
        blocks_for_sectors(dirty_sectors)
    };

    let mut buffer = [0u8; SECTOR_SIZE];
    for block in blocks {
        let Some(target_start) = backup_start_sector(last_sector, block) else {
            break;
        };
        for index in 0..block.sector_count {
            let primary = checked_add(block.start_sector, index)?;
            let target = checked_add(target_start, index)?;
            source.read_sector(u64::from(primary), &mut buffer)?;
            source.write_sector(u64::from(target), &buffer)?;
        }
    }
    Ok(())
}

pub fn commit_ok_sectors<S: SectorSource>(
    source: &mut S,
    dirty_sectors: &[u32],
    full: bool,
) -> Result<bool, SectorError> {
    let last_sector = last_sector(source)?;
    let blocks = if full {
        metadata_blocks()
    } else {
        blocks_for_sectors(dirty_sectors)
    };

    let mut primary = [0u8; SECTOR_SIZE];
    let mut backup = [0u8; SECTOR_SIZE];
    for block in blocks {
        let Some(target_start) = backup_start_sector(last_sector, block) else {
            break;
        };
        for index in 0..block.sector_count {
            let primary_sector = checked_add(block.start_sector, index)?;
            let backup_sector = checked_add(target_start, index)?;
            source.read_sector(u64::from(primary_sector), &mut primary)?;
            source.read_sector(u64::from(backup_sector), &mut backup)?;
            if primary != backup {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn last_sector<S: SectorSource>(source: &S) -> Result<u32, SectorError> {
    let count = u32::try_from(source.sector_count())
        .map_err(|_| SectorError::Unsupported("sector count exceeds u32"))?;
    count
        .checked_sub(1)
        .ok_or(SectorError::InvalidMetadata("empty sector source"))
}

fn checked_add(base: u32, offset: u32) -> Result<u32, SectorError> {
    base.checked_add(offset)
        .ok_or(SectorError::InvalidMetadata("sector range overflows"))
}

#[cfg(test)]
#[path = "commit/tests.rs"]
mod tests;
