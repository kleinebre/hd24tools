use std::fmt;
use std::io;

/// Errors returned by sector sources.
#[derive(Debug)]
pub enum SectorError {
    /// An underlying I/O error occurred.
    Io(io::Error),
    /// The supplied buffer length is not a non-zero multiple of the sector size.
    BufferNotSectorAligned { length: usize },
    /// The requested range lies outside the addressable area of the source.
    OutOfRange {
        start: u64,
        count: u64,
        capacity: u64,
    },
    /// The smart image header is missing or invalid.
    InvalidSmartImage(&'static str),
    /// The ADAT FST superblock is missing or invalid.
    InvalidSuperblock(&'static str),
    /// A file system metadata table is missing or invalid.
    InvalidMetadata(&'static str),
    /// The source was opened read-only but a write was attempted.
    ReadOnly,
    /// Write access was refused; the caller should retry read-only.
    ReadOnlyDevice,
    /// The output file already exists and overwriting was not requested.
    AlreadyExists,
    /// The backing file type or value is not supported.
    Unsupported(&'static str),
}

impl fmt::Display for SectorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "i/o error: {err}"),
            Self::BufferNotSectorAligned { length } => write!(
                f,
                "buffer length {length} is not a non-zero multiple of the sector size"
            ),
            Self::OutOfRange {
                start,
                count,
                capacity,
            } => write!(
                f,
                "range start {start} count {count} exceeds capacity {capacity}"
            ),
            Self::InvalidSmartImage(reason) => write!(f, "invalid smart image: {reason}"),
            Self::InvalidSuperblock(reason) => write!(f, "invalid ADAT FST superblock: {reason}"),
            Self::InvalidMetadata(reason) => write!(f, "invalid file system metadata: {reason}"),
            Self::ReadOnly => write!(f, "sector source is read-only"),
            Self::ReadOnlyDevice => write!(f, "write access is unavailable; retry read-only"),
            Self::AlreadyExists => write!(f, "output file already exists"),
            Self::Unsupported(reason) => write!(f, "unsupported sector source: {reason}"),
        }
    }
}

impl std::error::Error for SectorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for SectorError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}
