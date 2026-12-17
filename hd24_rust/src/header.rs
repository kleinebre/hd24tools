//! Header-file overlay for read-only drive access.
//!
//! HD24 header files contain the first part of an FST (superblock, drive info,
//! project and song metadata). Overlaying one on a drive lets the metadata be
//! examined or repaired without modifying the drive itself. Reads below the
//! header size come from the header; everything else comes from the drive.
//! Writes are accepted only within the header area, matching `hd24hexview`.

use std::path::Path;

use crate::error::SectorError;
use crate::fst::WordSwapSource;
use crate::image::{copy_sectors, paths_are_same};
use crate::mutation::set_song_length_on_source;
use crate::raw::RawSectorSource;
use crate::sector::{SECTOR_SIZE, SectorSource, buffer_sector_count, check_range};
use crate::{OpenMode, open_sector_source, open_sector_source_plain};

/// Number of sectors saved by the C++ **Create header file...** action.
pub const DEFAULT_HEADER_SECTORS: u64 = 0x701;
/// Number of sectors saved by the C++ power-failure recovery workflow.
pub const RECOVERY_HEADER_SECTORS: u64 = 0x10c77;

/// A sector source that overlays a header file on top of another source.
pub struct HeaderSectorSource {
    header: Box<dyn SectorSource>,
    data: Box<dyn SectorSource>,
    header_sectors: u64,
}

impl HeaderSectorSource {
    /// Create an overlay using `header` for its leading sectors.
    pub fn new(header: Box<dyn SectorSource>, data: Box<dyn SectorSource>) -> Self {
        let header_sectors = header.sector_count().min(data.sector_count());
        Self {
            header,
            data,
            header_sectors,
        }
    }

    /// Number of leading sectors supplied by the header file.
    pub fn header_sectors(&self) -> u64 {
        self.header_sectors
    }

    fn range(start: u64, buffer_len: usize) -> Result<(u64, u64), SectorError> {
        let count = buffer_sector_count(buffer_len)?;
        let end = start.checked_add(count).ok_or(SectorError::OutOfRange {
            start,
            count,
            capacity: u64::MAX,
        })?;
        Ok((count, end))
    }
}

impl SectorSource for HeaderSectorSource {
    fn sector_count(&self) -> u64 {
        self.data.sector_count()
    }

    fn is_writable(&self) -> bool {
        self.header.is_writable() || self.data.is_writable()
    }

    fn description(&self) -> &'static str {
        "header overlay"
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        let (count, end) = Self::range(start, buffer.len())?;
        check_range(start, count, self.sector_count())?;

        if start >= self.header_sectors {
            return self.data.read_sectors(start, buffer);
        }
        let header_count = self.header_sectors.min(end) - start;
        let split = header_count as usize * SECTOR_SIZE;
        let (head, tail) = buffer.split_at_mut(split);
        self.header.read_sectors(start, head)?;
        if !tail.is_empty() {
            self.data.read_sectors(start + header_count, tail)?;
        }
        Ok(count as usize)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        let (count, end) = Self::range(start, buffer.len())?;
        check_range(start, count, self.sector_count())?;

        if self.header_sectors == 0 {
            return self.data.write_sectors(start, buffer);
        }
        if start < self.header_sectors && end <= self.header_sectors {
            return self.header.write_sectors(start, buffer);
        }
        Err(SectorError::ReadOnly)
    }

    fn sync(&mut self) -> Result<(), SectorError> {
        self.header.sync()?;
        self.data.sync()
    }
}

/// Save the leading metadata sectors of a drive or image to a header file.
pub fn save_header_file(
    source_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    overwrite: bool,
) -> Result<u64, SectorError> {
    save_header_file_with_size(source_path, output_path, DEFAULT_HEADER_SECTORS, overwrite)
}

/// Save a specific number of leading sectors to a header file.
pub fn save_header_file_with_size(
    source_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    sectors: u64,
    overwrite: bool,
) -> Result<u64, SectorError> {
    let source_path = source_path.as_ref();
    let output_path = output_path.as_ref();
    if paths_are_same(source_path, output_path) {
        return Err(SectorError::Unsupported(
            "source and output are the same file",
        ));
    }
    let mut source = open_sector_source(source_path, OpenMode::ReadOnly)?;
    let sector_count = sectors.min(source.sector_count());
    let mut output = RawSectorSource::create(output_path, sector_count, overwrite)?;
    copy_sectors(&mut source, &mut output, sector_count)
}

/// Open a header overlay for read-only preview of a drive image.
///
/// The header file is writable so repair tools can redirect metadata writes
/// into it; the underlying drive remains read-only.
pub fn open_header_overlay(
    header_path: impl AsRef<Path>,
    data_path: impl AsRef<Path>,
) -> Result<HeaderSectorSource, SectorError> {
    let header = open_sector_source_plain(header_path, OpenMode::ReadWrite)?;
    let data = open_sector_source(data_path, OpenMode::ReadOnly)?;
    Ok(HeaderSectorSource::new(Box::new(header), Box::new(data)))
}

/// Repair a crashed recording by writing the new length into a header overlay.
///
/// A temporary header is saved from `data_path`, the overlay receives the song
/// length change, and the underlying drive is never written. `wamples` is
/// normally taken from a locate point. Returns the actual stored length.
pub fn recover_song_from_power_failure(
    data_path: impl AsRef<Path>,
    header_path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    wamples: u32,
) -> Result<u32, SectorError> {
    save_header_file_with_size(&data_path, &header_path, RECOVERY_HEADER_SECTORS, true)?;
    let overlay = open_header_overlay(header_path, data_path)?;
    let mut fst = WordSwapSource::new(overlay);
    set_song_length_on_source(&mut fst, project_index, song_index, wamples, false)
}

#[cfg(test)]
mod tests;
