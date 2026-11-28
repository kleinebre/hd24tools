//! Discovery of HD24 drives attached to the local machine.
//!
//! On Linux, whole block devices are enumerated from `/sys/class/block`
//! instead of guessing `/dev/sd?` names. This is the kernel's authoritative
//! list, works for SATA, USB, NVMe, MMC and other transports, and lets us skip
//! partitions and virtual devices without depending on udev or external tools.
//! macOS enumerates `/dev/diskN` whole-disk nodes; Windows probes the
//! `\\.\PhysicalDriveN` device namespace.

use crate::error::SectorError;
use crate::fst::{SUPERBLOCK_MAGIC, Superblock, swap_words_in_place};
use crate::sector::SECTOR_SIZE;
use crate::{OpenMode, open_sector_source};
use std::path::{Path, PathBuf};

/// Device-name prefixes that never represent a directly attached HD24 disk.
#[cfg(any(test, target_os = "linux"))]
const VIRTUAL_DEVICE_PREFIXES: [&str; 9] =
    ["loop", "ram", "zram", "fd", "sr", "dm-", "md", "nbd", "rbd"];

/// Return whether `name` should be probed as a physical whole-disk device.
#[cfg(any(test, target_os = "linux"))]
pub(crate) fn is_candidate_device(name: &str, is_partition: bool) -> bool {
    if is_partition {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    !VIRTUAL_DEVICE_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

/// Return whether a macOS `/dev` name is a whole disk and not a partition or
/// raw character-device alias.
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn is_macos_whole_disk_name(name: &str) -> bool {
    let Some(digits) = name.strip_prefix("disk") else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

/// Build the Windows device path for a physical drive index.
#[cfg(any(test, windows))]
pub(crate) fn windows_physical_drive_path(index: u32) -> PathBuf {
    PathBuf::from(format!(r"\\.\PhysicalDrive{index}"))
}

fn sorted_devices(mut devices: Vec<PathBuf>) -> Vec<PathBuf> {
    devices.sort();
    devices.dedup();
    devices
}

/// List whole block devices that are plausible HD24 carriers.
///
/// Detection uses sysfs on Linux, `/dev/diskN` names on macOS and the
/// `\\.\PhysicalDriveN` namespace on Windows. Other platforms can still open a
/// drive explicitly with a device path.
#[cfg(target_os = "linux")]
pub fn system_block_devices() -> Result<Vec<PathBuf>, SectorError> {
    block_devices_in(Path::new("/"))
}

/// Enumerate whole devices from a sysroot, allowing tests to supply a fake
/// `/sys/class/block` and `/dev` tree.
#[cfg(target_os = "linux")]
pub(crate) fn block_devices_in(root: &Path) -> Result<Vec<PathBuf>, SectorError> {
    let entries = match std::fs::read_dir(root.join("sys/class/block")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(SectorError::Unsupported(
                "automatic drive detection requires /sys/class/block",
            ));
        }
        Err(error) => return Err(error.into()),
    };

    let mut devices = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let is_partition = entry.path().join("partition").exists();
        if !is_candidate_device(&name, is_partition) {
            continue;
        }
        let path = root.join("dev").join(&name);
        if path.exists() {
            devices.push(path);
        }
    }
    Ok(sorted_devices(devices))
}

/// List whole block devices that are plausible HD24 carriers.
#[cfg(target_os = "macos")]
pub fn system_block_devices() -> Result<Vec<PathBuf>, SectorError> {
    let entries = match std::fs::read_dir("/dev") {
        Ok(entries) => entries,
        Err(error) => return Err(error.into()),
    };

    let mut devices = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !is_macos_whole_disk_name(&name) {
            continue;
        }
        let path = Path::new("/dev").join(&name);
        if path.exists() {
            devices.push(path);
        }
    }
    Ok(sorted_devices(devices))
}

/// List whole block devices that are plausible HD24 carriers.
///
/// A zero-access handle establishes that a physical drive exists without
/// requiring Administrator rights; reading sectors still needs elevated access.
#[cfg(windows)]
pub fn system_block_devices() -> Result<Vec<PathBuf>, SectorError> {
    use std::os::windows::fs::OpenOptionsExt;

    const MAX_PHYSICAL_DRIVES: u32 = 64;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;

    let mut devices = Vec::new();
    for index in 0..MAX_PHYSICAL_DRIVES {
        let path = windows_physical_drive_path(index);
        let probe = std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path);
        if probe.is_ok() {
            devices.push(path);
        }
    }
    Ok(sorted_devices(devices))
}

/// List whole block devices that are plausible HD24 carriers.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn system_block_devices() -> Result<Vec<PathBuf>, SectorError> {
    Err(SectorError::Unsupported(
        "automatic drive detection is only implemented on Linux, macOS and Windows",
    ))
}

/// Return whether `path` contains an ADAT FST file system.
///
/// The check reads sector zero through the normal source abstraction, so raw
/// drive devices, raw images and smart images are all handled transparently.
/// Only a structurally valid FST superblock is accepted; this avoids treating a
/// stale superblock on a discarded drive as a live HD24 disk.
pub fn probe_fst(path: impl AsRef<Path>) -> Result<bool, SectorError> {
    let mut source = open_sector_source(path, OpenMode::ReadOnly)?;
    let mut sector = [0u8; SECTOR_SIZE];
    match source.read_sector(0, &mut sector) {
        Ok(()) => {}
        Err(SectorError::OutOfRange { .. }) => return Ok(false),
        Err(error) => return Err(error),
    }
    swap_words_in_place(&mut sector);
    if &sector[0..8] != SUPERBLOCK_MAGIC {
        return Ok(false);
    }
    match Superblock::parse(&sector) {
        Ok(_) => Ok(true),
        Err(SectorError::InvalidSuperblock(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn detect_in(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    paths
        .into_iter()
        .filter(|path| probe_fst(path).unwrap_or(false))
        .collect()
}

/// Detect all attached drives containing a valid ADAT FST file system.
pub fn detect_fst_drives() -> Result<Vec<PathBuf>, SectorError> {
    Ok(detect_in(system_block_devices()?))
}
