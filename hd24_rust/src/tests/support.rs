use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::error::SectorError;
use crate::fst::{
    FileAllocationTable, LOCATE_POINT_COUNT, LocatePoint, SUPERBLOCK_MAGIC, SUPERBLOCK_SIGNATURE,
    SongEntry, Superblock,
};
use crate::sector::{SECTOR_SIZE, SectorSource};

static IMAGE_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn remove_image_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    crate::undo::remove_all_overlay_files(path);
}

pub(crate) struct TempImage(PathBuf);

impl TempImage {
    pub(crate) fn new(prefix: &str) -> Self {
        let id = IMAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24_rust_support_{prefix}_{}_{}.h24",
            std::process::id(),
            id
        ));
        remove_image_files(&path);
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempImage {
    fn drop(&mut self) {
        remove_image_files(&self.0);
    }
}

pub(crate) fn create_test_image(path: &Path, songs: &[(&str, u32, u32)], wamples: u32) -> u32 {
    use crate::format::{
        AUDIO_BLOCK_SECTORS, FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image,
    };
    use crate::mutation::{create_song, set_song_length};

    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * songs.len() as u32;
    create_smart_hd24_image(path, &FormatParams::new(total_sectors), false).unwrap();
    let mut last_wamples = 0;
    for (name, rate, tracks) in songs {
        let song = create_song(path, 1, name, *rate, *tracks).unwrap();
        last_wamples = set_song_length(path, 1, song, wamples, true).unwrap();
    }
    last_wamples
}

pub(crate) struct MemorySource {
    data: Vec<u8>,
}

impl MemorySource {
    pub(crate) fn with_sectors(count: usize) -> Self {
        Self {
            data: vec![0u8; count * SECTOR_SIZE],
        }
    }

    pub(crate) fn block_mut(&mut self, start_sector: usize, sector_count: usize) -> &mut [u8] {
        let start = start_sector * SECTOR_SIZE;
        let end = start + sector_count * SECTOR_SIZE;
        &mut self.data[start..end]
    }
}

impl SectorSource for MemorySource {
    fn sector_count(&self) -> u64 {
        (self.data.len() / SECTOR_SIZE) as u64
    }

    fn is_writable(&self) -> bool {
        true
    }

    fn description(&self) -> &'static str {
        "memory"
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        let count = buffer.len() / SECTOR_SIZE;
        let start = start as usize;
        let end = start + count;
        let source = self
            .data
            .get(start * SECTOR_SIZE..end * SECTOR_SIZE)
            .ok_or(SectorError::OutOfRange {
                start: start as u64,
                count: count as u64,
                capacity: self.sector_count(),
            })?;
        buffer.copy_from_slice(source);
        Ok(count)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        let count = buffer.len() / SECTOR_SIZE;
        let start = start as usize;
        let end = start + count;
        let capacity = self.sector_count();
        let target = self
            .data
            .get_mut(start * SECTOR_SIZE..end * SECTOR_SIZE)
            .ok_or(SectorError::OutOfRange {
                start: start as u64,
                count: count as u64,
                capacity,
            })?;
        target.copy_from_slice(buffer);
        Ok(count)
    }
}

pub(crate) struct CountingSource {
    data: Vec<u8>,
    reads: Arc<AtomicUsize>,
}

impl CountingSource {
    pub(crate) fn new(data: Vec<u8>) -> (Self, Arc<AtomicUsize>) {
        let reads = Arc::new(AtomicUsize::new(0));
        (
            Self {
                data,
                reads: Arc::clone(&reads),
            },
            reads,
        )
    }
}

impl SectorSource for CountingSource {
    fn sector_count(&self) -> u64 {
        (self.data.len() / SECTOR_SIZE) as u64
    }

    fn is_writable(&self) -> bool {
        false
    }

    fn description(&self) -> &'static str {
        "counting"
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        let count = buffer.len() / SECTOR_SIZE;
        let start = start as usize;
        let end = start + count;
        let source = self
            .data
            .get(start * SECTOR_SIZE..end * SECTOR_SIZE)
            .ok_or(SectorError::OutOfRange {
                start: start as u64,
                count: count as u64,
                capacity: self.sector_count(),
            })?;
        buffer.copy_from_slice(source);
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(count)
    }

    fn write_sectors(&mut self, _start: u64, _buffer: &[u8]) -> Result<usize, SectorError> {
        Err(SectorError::ReadOnly)
    }
}

pub(crate) fn superblock(audio_block_sectors: u32) -> Superblock {
    let mut sector = [0u8; SECTOR_SIZE];
    sector[0..8].copy_from_slice(SUPERBLOCK_MAGIC);
    sector[12..16].copy_from_slice(&SUPERBLOCK_SIGNATURE);
    sector[0x10..0x14].copy_from_slice(&audio_block_sectors.to_be_bytes());
    sector[0x14..0x18].copy_from_slice(&1u32.to_be_bytes());
    Superblock::parse(&sector).unwrap()
}

pub(crate) fn song(
    physical_channels: u8,
    sample_rate: u32,
    bit_depth: u8,
    wamples: u32,
) -> SongEntry {
    SongEntry {
        audio_blocks: 1,
        unknown_04: 0,
        interlace_sample_scale: 0,
        interlace_sector_scale: 0,
        interlace_byte_scale: 0,
        short_name: [0; 8],
        short_name_tail: [0; 2],
        unknown_30: 0,
        physical_channels,
        sample_rate,
        bit_depth,
        wamples,
        write_protect: 0,
        track_slips: [0; 24],
        locate_points: [LocatePoint {
            timecode: 0,
            name: [0; 8],
        }; LOCATE_POINT_COUNT],
        long_name: [0; 64],
    }
}

pub(crate) fn allocation(entries: &[(u32, u32)]) -> FileAllocationTable {
    let mut buffer = vec![0u8; (entries.len() + 1) * 8];
    for (index, (start, blocks)) in entries.iter().enumerate() {
        let offset = index * 8;
        buffer[offset..offset + 4].copy_from_slice(&start.to_be_bytes());
        buffer[offset + 4..offset + 8].copy_from_slice(&blocks.to_be_bytes());
    }
    FileAllocationTable::parse(&buffer)
}
