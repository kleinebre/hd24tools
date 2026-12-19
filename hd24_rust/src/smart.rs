use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::error::SectorError;
use crate::sector::{SECTOR_SIZE, SectorSource, buffer_sector_count, check_range};

/// Signature at the start of every smart drive image.
pub const SMART_IMAGE_SIGNATURE: &[u8; 8] = b"SMARTIMG";
/// Recommended cluster size (2 MiB).
pub const DEFAULT_CLUSTER_SECTORS: u32 = 4096;
/// First container sector of the virtual drive's data area.
///
/// One header sector plus 8192 allocation-table sectors, enough for the full
/// 2 TiB / 2^20 cluster range.
pub const SMART_IMAGE_DATA_START: u32 = 8193;

const ENTRIES_PER_SECTOR: u64 = (SECTOR_SIZE / 4) as u64;
const ALLOCATION_TABLE_START_SECTOR: u64 = 1;

/// Parsed header (sector 0) of a smart drive image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmartHeader {
    pub uuid: [u8; 16],
    pub cluster_sectors: u32,
    /// Number of the last addressable sector (drive size in sectors - 1).
    pub last_sector: u32,
    /// Container sector where the virtual drive's sector 0 lives.
    pub data_start: u32,
}

impl SmartHeader {
    /// Parse a smart image header from the first 512 bytes of an image.
    pub fn parse(buffer: &[u8]) -> Result<Self, SectorError> {
        if buffer.len() < SECTOR_SIZE {
            return Err(SectorError::InvalidSmartImage("truncated header"));
        }
        if &buffer[0..8] != SMART_IMAGE_SIGNATURE {
            return Err(SectorError::InvalidSmartImage("missing SMARTIMG signature"));
        }

        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&buffer[8..24]);

        let cluster_sectors = read_u32(buffer, 24);
        if cluster_sectors == 0 {
            return Err(SectorError::InvalidSmartImage("cluster size is zero"));
        }

        let header = Self {
            uuid,
            cluster_sectors,
            last_sector: read_u32(buffer, 28),
            data_start: read_u32(buffer, 32),
        };
        if header.data_start == 0 {
            return Err(SectorError::InvalidSmartImage("data start is zero"));
        }
        Ok(header)
    }

    /// Serialize the header into a full sector.
    pub fn serialize(&self) -> [u8; SECTOR_SIZE] {
        let mut buffer = [0u8; SECTOR_SIZE];
        buffer[0..8].copy_from_slice(SMART_IMAGE_SIGNATURE);
        buffer[8..24].copy_from_slice(&self.uuid);
        write_u32(&mut buffer, 24, self.cluster_sectors);
        write_u32(&mut buffer, 28, self.last_sector);
        write_u32(&mut buffer, 32, self.data_start);
        buffer
    }

    /// Number of clusters needed to cover the whole virtual drive.
    pub fn cluster_count(&self) -> u64 {
        let sectors = self.last_sector as u64 + 1;
        sectors.div_ceil(self.cluster_sectors as u64)
    }

    fn sector_count(&self) -> u64 {
        self.last_sector as u64 + 1
    }
}

/// A sector source backed by a "smart" drive image.
///
/// Only clusters that have ever been written are stored in the backing file.
/// Reads of never-written clusters return zeroes. Writes allocate clusters
/// lazily by appending them to the image and recording their location in the
/// cluster allocation table.
pub struct SmartSectorSource {
    file: File,
    header: SmartHeader,
    writable: bool,
}

impl SmartSectorSource {
    /// Create a new smart image capable of holding `total_sectors` sectors.
    pub fn create(path: impl AsRef<Path>, total_sectors: u32) -> Result<Self, SectorError> {
        if total_sectors == 0 {
            return Err(SectorError::InvalidSmartImage("drive size is zero"));
        }

        let cluster_sectors = DEFAULT_CLUSTER_SECTORS;
        let allocation_sectors =
            (SMART_IMAGE_DATA_START - ALLOCATION_TABLE_START_SECTOR as u32) as u64;
        let required_sectors = ((total_sectors as u64).div_ceil(cluster_sectors as u64) * 4)
            .div_ceil(SECTOR_SIZE as u64);
        if required_sectors > allocation_sectors {
            return Err(SectorError::InvalidSmartImage(
                "drive too large for allocation table",
            ));
        }

        let header = SmartHeader {
            uuid: [0u8; 16],
            cluster_sectors,
            last_sector: total_sectors - 1,
            data_start: SMART_IMAGE_DATA_START,
        };

        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;

        file.write_all(&header.serialize())?;
        let zero_bytes = allocation_sectors as usize * SECTOR_SIZE;
        let zeros = vec![0u8; zero_bytes.min(64 * 1024)];
        if !zeros.is_empty() {
            for offset in (0..zero_bytes).step_by(zeros.len()) {
                let length = (zero_bytes - offset).min(zeros.len());
                file.write_all(&zeros[..length])?;
            }
        }
        file.flush()?;

        let mut source = Self {
            file,
            header,
            writable: true,
        };
        // The first cluster is always reserved so that a zero allocation entry
        // unambiguously means "not allocated".
        source.allocate_cluster(0)?;
        Ok(source)
    }

    /// Open an existing smart image for reading.
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, SectorError> {
        let (file, header) = Self::open_header(path, false)?;
        Ok(Self {
            file,
            header,
            writable: false,
        })
    }

    /// Open an existing smart image for reading and writing.
    pub fn open_read_write(path: impl AsRef<Path>) -> Result<Self, SectorError> {
        let (file, header) = Self::open_header(path, true)?;
        Ok(Self {
            file,
            header,
            writable: true,
        })
    }

    /// The parsed image header.
    pub fn header(&self) -> &SmartHeader {
        &self.header
    }

    fn open_header(
        path: impl AsRef<Path>,
        writable: bool,
    ) -> Result<(File, SmartHeader), SectorError> {
        let mut file = if writable {
            OpenOptions::new().read(true).write(true).open(path)?
        } else {
            File::open(path)?
        };
        let mut buffer = [0u8; SECTOR_SIZE];
        file.read_exact(&mut buffer)
            .map_err(|_| SectorError::InvalidSmartImage("truncated header"))?;
        let header = SmartHeader::parse(&buffer)?;
        Ok((file, header))
    }

    fn allocation_entry_offset(&self, cluster: u64) -> u64 {
        let sector = ALLOCATION_TABLE_START_SECTOR + cluster / ENTRIES_PER_SECTOR;
        let index = cluster % ENTRIES_PER_SECTOR;
        sector * SECTOR_SIZE as u64 + index * 4
    }

    fn read_allocation_entry(&mut self, cluster: u64) -> Result<u32, SectorError> {
        let offset = self.allocation_entry_offset(cluster);
        self.file.seek(SeekFrom::Start(offset))?;
        let mut bytes = [0u8; 4];
        self.file.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn write_allocation_entry(&mut self, cluster: u64, value: u32) -> Result<(), SectorError> {
        let offset = self.allocation_entry_offset(cluster);
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.write_all(&value.to_le_bytes())?;
        Ok(())
    }

    /// Cluster indices with allocated smart-image entries.
    pub fn allocated_clusters(&mut self) -> Result<Vec<u32>, SectorError> {
        let mut out = Vec::new();
        let count = self.header.cluster_count();
        for cluster in 0..count {
            let entry = self.read_allocation_entry(cluster)?;
            if entry != 0 {
                let cluster = u32::try_from(cluster)
                    .map_err(|_| SectorError::Unsupported("cluster index exceeds 32 bits"))?;
                out.push(cluster);
            }
        }
        Ok(out)
    }

    fn cluster_container_sector(&self, cluster: u64, entry: u32) -> u64 {
        if cluster == 0 {
            entry as u64
        } else {
            entry as u64 + self.header.data_start as u64
        }
    }

    fn allocate_cluster(&mut self, cluster: u64) -> Result<u32, SectorError> {
        let existing = self.read_allocation_entry(cluster)?;
        if existing != 0 {
            return Ok(existing);
        }

        let data_start = self.header.data_start as u64;

        // Make sure cluster 0 exists; otherwise its allocation entry could not
        // be distinguished from the "not allocated" value.
        if cluster != 0 && self.read_allocation_entry(0)? == 0 {
            self.allocate_cluster(0)?;
        }

        let new_container = self.file.metadata()?.len().div_ceil(SECTOR_SIZE as u64);
        if new_container < data_start {
            return Err(SectorError::InvalidSmartImage(
                "image is smaller than its data area",
            ));
        }
        if cluster != 0 && new_container == data_start {
            return Err(SectorError::InvalidSmartImage(
                "data area does not reserve its first cluster",
            ));
        }

        let entry = if cluster == 0 {
            new_container
        } else {
            new_container - data_start
        };

        let entry = u32::try_from(entry)
            .map_err(|_| SectorError::Unsupported("smart image address exceeds 32 bits"))?;

        self.file
            .seek(SeekFrom::Start(new_container * SECTOR_SIZE as u64))?;
        self.write_zero_sectors(self.header.cluster_sectors as u64)?;
        self.write_allocation_entry(cluster, entry)?;
        Ok(entry)
    }

    fn write_zero_sectors(&mut self, sectors: u64) -> Result<(), SectorError> {
        static ZERO_CHUNK: [u8; 64 * 1024] = [0u8; 64 * 1024];

        let mut remaining = sectors * SECTOR_SIZE as u64;
        while remaining > 0 {
            let chunk = remaining.min(ZERO_CHUNK.len() as u64) as usize;
            self.file.write_all(&ZERO_CHUNK[..chunk])?;
            remaining -= chunk as u64;
        }
        Ok(())
    }
}

impl SectorSource for SmartSectorSource {
    fn sector_count(&self) -> u64 {
        self.header.sector_count()
    }

    fn is_writable(&self) -> bool {
        self.writable
    }

    fn description(&self) -> &'static str {
        "smart"
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        let count = buffer_sector_count(buffer.len())?;
        check_range(start, count, self.sector_count())?;

        let cluster_sectors = self.header.cluster_sectors as u64;
        let mut done = 0u64;
        while done < count {
            let sector = start + done;
            let cluster = sector / cluster_sectors;
            let offset = sector % cluster_sectors;
            let chunk = (cluster_sectors - offset).min(count - done);

            let begin = (done as usize) * SECTOR_SIZE;
            let end = begin + (chunk as usize) * SECTOR_SIZE;
            let destination = &mut buffer[begin..end];

            let entry = self.read_allocation_entry(cluster)?;
            if entry == 0 {
                destination.fill(0);
            } else {
                let container = self.cluster_container_sector(cluster, entry);
                self.file
                    .seek(SeekFrom::Start((container + offset) * SECTOR_SIZE as u64))?;
                self.file.read_exact(destination)?;
            }
            done += chunk;
        }
        Ok(count as usize)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        if !self.writable {
            return Err(SectorError::ReadOnly);
        }
        let count = buffer_sector_count(buffer.len())?;
        check_range(start, count, self.sector_count())?;

        let cluster_sectors = self.header.cluster_sectors as u64;
        let mut done = 0u64;
        while done < count {
            let sector = start + done;
            let cluster = sector / cluster_sectors;
            let offset = sector % cluster_sectors;
            let chunk = (cluster_sectors - offset).min(count - done);

            let mut entry = self.read_allocation_entry(cluster)?;
            if entry == 0 {
                entry = self.allocate_cluster(cluster)?;
            }
            let container = self.cluster_container_sector(cluster, entry);

            let begin = (done as usize) * SECTOR_SIZE;
            let end = begin + (chunk as usize) * SECTOR_SIZE;
            self.file
                .seek(SeekFrom::Start((container + offset) * SECTOR_SIZE as u64))?;
            self.file.write_all(&buffer[begin..end])?;
            done += chunk;
        }
        Ok(count as usize)
    }

    fn sync(&mut self) -> Result<(), SectorError> {
        self.file.sync_all()?;
        Ok(())
    }
}

fn read_u32(buffer: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buffer[offset],
        buffer[offset + 1],
        buffer[offset + 2],
        buffer[offset + 3],
    ])
}

fn write_u32(buffer: &mut [u8], offset: usize, value: u32) {
    buffer[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
