use std::fs;
use std::path::Path;

use crate::error::SectorError;
use crate::format::{FormatGeometry, FormatParams, format_hd24};
use crate::raw::RawSectorSource;
use crate::sector::{SECTOR_SIZE, SectorSource};
use crate::{OpenMode, open_sector_source};

const COPY_SECTORS: u64 = 2048;

/// Copy every sector of a drive or image into a new raw image.
///
/// The source is always opened read-only. Existing output files are left
/// untouched unless `overwrite` is true. Returns the number of copied sectors.
pub fn save_drive_image(
    source_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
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
    let total_sectors = source.sector_count();
    let mut output = RawSectorSource::create(output_path, total_sectors, overwrite)?;
    copy_sectors(&mut source, &mut output, total_sectors)
}

/// Quick-format a writable drive image with new volume and project names.
///
/// Block devices are rejected. The existing image size is preserved; only the
/// HD24 metadata sectors are rewritten.
pub fn format_image(
    path: impl AsRef<Path>,
    volume_name: &str,
    project_name: &str,
) -> Result<FormatGeometry, SectorError> {
    let mut source = open_sector_source(path, OpenMode::ReadWrite)?;
    let total_sectors = u32::try_from(source.sector_count())
        .map_err(|_| SectorError::Unsupported("drive image exceeds 2 TiB"))?;
    let params = FormatParams {
        total_sectors,
        volume_name: volume_name.to_owned(),
        project_name: project_name.to_owned(),
    };
    format_hd24(&mut source, &params)
}

pub(crate) fn copy_sectors(
    source: &mut impl SectorSource,
    output: &mut impl SectorSource,
    total_sectors: u64,
) -> Result<u64, SectorError> {
    let mut buffer = vec![0u8; COPY_SECTORS as usize * SECTOR_SIZE];
    let mut copied = 0;
    while copied < total_sectors {
        let count = (total_sectors - copied).min(COPY_SECTORS);
        let length = count as usize * SECTOR_SIZE;
        source.read_sectors(copied, &mut buffer[..length])?;
        output.write_sectors(copied, &buffer[..length])?;
        copied += count;
    }
    Ok(copied)
}

pub(crate) fn paths_are_same(first: &Path, second: &Path) -> bool {
    if first == second {
        return true;
    }
    let Ok(first_metadata) = fs::metadata(first) else {
        return false;
    };
    let Ok(second_metadata) = fs::metadata(second) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        first_metadata.dev() == second_metadata.dev()
            && first_metadata.ino() == second_metadata.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = (first_metadata, second_metadata);
        false
    }
}

#[cfg(test)]
mod tests;
