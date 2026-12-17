use crate::error::SectorError;

/// Size in bytes of a single sector on an ADAT/HD24 drive.
pub const SECTOR_SIZE: usize = 512;

/// A random-access source of fixed-size sectors.
///
/// Implementations provide the transparent view used by the rest of the
/// library: a raw device/file, a raw drive image, or a "smart" drive image
/// all look the same to callers.
pub trait SectorSource: Send {
    /// Number of addressable sectors.
    fn sector_count(&self) -> u64;

    /// Whether [`SectorSource::write_sectors`] may succeed.
    fn is_writable(&self) -> bool;

    /// Short human-readable name of the source kind.
    fn description(&self) -> &'static str;

    /// Read whole sectors into `buffer`.
    ///
    /// `buffer.len()` must be a non-zero multiple of [`SECTOR_SIZE`].
    /// Returns the number of sectors read.
    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError>;

    /// Write whole sectors from `buffer`.
    ///
    /// `buffer.len()` must be a non-zero multiple of [`SECTOR_SIZE`].
    /// Returns the number of sectors written.
    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError>;

    /// Flush pending writes to the underlying medium.
    ///
    /// Implementations backed by an operating-system cache should force the
    /// data out so callers can measure real media throughput. Sources without
    /// a cache may leave the default no-op.
    fn sync(&mut self) -> Result<(), SectorError> {
        Ok(())
    }

    /// Read a single sector into `sector`.
    fn read_sector(
        &mut self,
        sector: u64,
        buffer: &mut [u8; SECTOR_SIZE],
    ) -> Result<(), SectorError> {
        self.read_sectors(sector, buffer).map(|_| ())
    }

    /// Write a single sector from `sector`.
    fn write_sector(&mut self, sector: u64, buffer: &[u8; SECTOR_SIZE]) -> Result<(), SectorError> {
        self.write_sectors(sector, buffer).map(|_| ())
    }
}

impl<T: SectorSource + ?Sized> SectorSource for Box<T> {
    fn sector_count(&self) -> u64 {
        self.as_ref().sector_count()
    }

    fn is_writable(&self) -> bool {
        self.as_ref().is_writable()
    }

    fn description(&self) -> &'static str {
        self.as_ref().description()
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        self.as_mut().read_sectors(start, buffer)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        self.as_mut().write_sectors(start, buffer)
    }

    fn sync(&mut self) -> Result<(), SectorError> {
        self.as_mut().sync()
    }
}

impl<T: SectorSource + ?Sized> SectorSource for &mut T {
    fn sector_count(&self) -> u64 {
        (**self).sector_count()
    }

    fn is_writable(&self) -> bool {
        (**self).is_writable()
    }

    fn description(&self) -> &'static str {
        (**self).description()
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        (**self).read_sectors(start, buffer)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        (**self).write_sectors(start, buffer)
    }

    fn sync(&mut self) -> Result<(), SectorError> {
        (**self).sync()
    }
}

/// Validate a sector buffer and return the number of sectors it holds.
pub(crate) fn buffer_sector_count(length: usize) -> Result<u64, SectorError> {
    if length == 0 || !length.is_multiple_of(SECTOR_SIZE) {
        return Err(SectorError::BufferNotSectorAligned { length });
    }
    Ok((length / SECTOR_SIZE) as u64)
}

/// Validate that `[start, start + count)` fits within `capacity`.
pub(crate) fn check_range(start: u64, count: u64, capacity: u64) -> Result<(), SectorError> {
    let end = start.checked_add(count).ok_or(SectorError::OutOfRange {
        start,
        count,
        capacity,
    })?;
    if end > capacity {
        return Err(SectorError::OutOfRange {
            start,
            count,
            capacity,
        });
    }
    Ok(())
}
