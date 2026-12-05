use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::error::SectorError;
use crate::sector::{SECTOR_SIZE, SectorSource, buffer_sector_count, check_range};

/// A raw sector source backed by a regular file, a block device or any other
/// seekable file.
///
/// Raw drive images and physical drive devices are handled identically; the
/// only difference is how the total sector count is determined.
pub struct RawSectorSource {
    file: File,
    sector_count: u64,
    writable: bool,
}

impl RawSectorSource {
    /// Open `path` for reading.
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, SectorError> {
        let file = File::open(path)?;
        Self::from_file(file, false)
    }

    /// Open `path` for reading and writing.
    ///
    /// Block devices are opened with the same flags as images. The caller is
    /// responsible for confirming that writing is allowed; a failed open is
    /// retried read-only by [`crate::open_sector_source`].
    pub fn open_read_write(path: impl AsRef<Path>) -> Result<Self, SectorError> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        Self::from_file(file, true)
    }

    /// Create a new raw image with exactly `sector_count` sectors.
    ///
    /// When `overwrite` is `false`, an existing file is left untouched and
    /// [`SectorError::AlreadyExists`] is returned.
    pub fn create(
        path: impl AsRef<Path>,
        sector_count: u64,
        overwrite: bool,
    ) -> Result<Self, SectorError> {
        let path = path.as_ref();
        if !overwrite && path.exists() {
            return Err(SectorError::AlreadyExists);
        }
        if path.exists() && is_block_device(path)? {
            return Err(SectorError::ReadOnlyDevice);
        }
        let bytes = sector_count
            .checked_mul(SECTOR_SIZE as u64)
            .ok_or(SectorError::Unsupported("raw image is too large"))?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        file.set_len(bytes)?;
        Ok(Self {
            file,
            sector_count,
            writable: true,
        })
    }

    fn from_file(mut file: File, writable: bool) -> Result<Self, SectorError> {
        let sector_count = detect_sector_count(&mut file)?;
        Ok(Self {
            file,
            sector_count,
            writable,
        })
    }

    fn seek_to_sector(&mut self, sector: u64) -> Result<(), SectorError> {
        self.file
            .seek(SeekFrom::Start(sector.saturating_mul(SECTOR_SIZE as u64)))?;
        Ok(())
    }
}

impl SectorSource for RawSectorSource {
    fn sector_count(&self) -> u64 {
        self.sector_count
    }

    fn is_writable(&self) -> bool {
        self.writable
    }

    fn description(&self) -> &'static str {
        "raw"
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        let count = buffer_sector_count(buffer.len())?;
        check_range(start, count, self.sector_count)?;
        self.seek_to_sector(start)?;
        self.file.read_exact(buffer)?;
        Ok(count as usize)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        if !self.writable {
            return Err(SectorError::ReadOnly);
        }
        let count = buffer_sector_count(buffer.len())?;
        check_range(start, count, self.sector_count)?;
        self.seek_to_sector(start)?;
        self.file.write_all(buffer)?;
        Ok(count as usize)
    }

    fn sync(&mut self) -> Result<(), SectorError> {
        self.file.sync_all()?;
        Ok(())
    }
}

/// Determine the number of whole sectors addressable through `file`.
///
/// Regular files use their metadata length. Unix block devices use a platform
/// size query, falling back to seeking to the end. Linux uses `BLKGETSIZE64`;
/// Windows uses `IOCTL_DISK_GET_LENGTH_INFO` for physical-drive handles.
fn detect_sector_count(file: &mut File) -> Result<u64, SectorError> {
    let metadata = file.metadata()?;
    let file_type = metadata.file_type();

    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if file_type.is_block_device() {
            #[cfg(target_os = "linux")]
            let bytes = block_device_size(file).or_else(|_| seek_file_size(file))?;
            #[cfg(not(target_os = "linux"))]
            let bytes = seek_file_size(file)?;
            return Ok(bytes / SECTOR_SIZE as u64);
        }
        if file_type.is_char_device() {
            return Err(SectorError::Unsupported("character device"));
        }
    }

    #[cfg(windows)]
    if let Ok(bytes) = windows_device_size(file) {
        return Ok(bytes / SECTOR_SIZE as u64);
    }

    if file_type.is_file() {
        return Ok(metadata.len() / SECTOR_SIZE as u64);
    }

    Err(SectorError::Unsupported(
        "not a regular file or block device",
    ))
}

/// Determine a file's size by seeking to its end, restoring the position.
///
/// This is the portable Unix fallback for block devices. On Linux the
/// `BLKGETSIZE64` ioctl is preferred because it cannot disturb the file
/// position and does not depend on the device supporting `SEEK_END`.
#[cfg(unix)]
pub(crate) fn seek_file_size(file: &mut File) -> Result<u64, SectorError> {
    let position = file.stream_position()?;
    let size = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(position))?;
    Ok(size)
}

fn is_block_device(path: &Path) -> Result<bool, SectorError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        Ok(std::fs::metadata(path)?.file_type().is_block_device())
    }

    #[cfg(not(unix))]
    {
        let _ = std::fs::metadata(path)?;
        Ok(false)
    }
}

#[cfg(target_os = "linux")]
fn block_device_size(file: &File) -> Result<u64, SectorError> {
    use std::os::unix::io::AsRawFd;

    // _IOR(0x12, 114, size_t)
    const BLKGETSIZE64: libc::c_ulong = 0x8008_1272;

    let mut size: u64 = 0;
    // SAFETY: `fd` is valid for the lifetime of `file` and the ioctl writes a
    // `u64` to the provided, correctly-typed pointer.
    let result = unsafe { libc::ioctl(file.as_raw_fd(), BLKGETSIZE64, &mut size) };
    if result != 0 {
        return Err(SectorError::Io(std::io::Error::last_os_error()));
    }
    Ok(size)
}

#[cfg(windows)]
pub(crate) const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;

#[cfg(windows)]
pub(crate) fn windows_device_size(file: &File) -> Result<u64, SectorError> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    struct GetLengthInformation {
        length: i64,
    }

    unsafe extern "system" {
        fn DeviceIoControl(
            handle: *mut c_void,
            code: u32,
            input: *const c_void,
            input_size: u32,
            output: *mut c_void,
            output_size: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }

    let mut information = GetLengthInformation { length: 0 };
    let mut returned = 0u32;
    let result = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            IOCTL_DISK_GET_LENGTH_INFO,
            std::ptr::null(),
            0,
            &mut information as *mut GetLengthInformation as *mut c_void,
            std::mem::size_of::<GetLengthInformation>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if result == 0 {
        return Err(SectorError::Io(std::io::Error::last_os_error()));
    }
    checked_disk_length(information.length)
}

#[cfg(windows)]
pub(crate) fn checked_disk_length(length: i64) -> Result<u64, SectorError> {
    u64::try_from(length).map_err(|_| SectorError::Unsupported("negative disk length"))
}
