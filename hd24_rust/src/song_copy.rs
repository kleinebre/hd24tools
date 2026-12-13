//! Verbatim song-to-song copies between HD24 drives.
//!
//! A copy never decodes or rewrites samples. The source and target songs must
//! share the same track count, sample rate and bit depth, so each source audio
//! block can be written unchanged into a corresponding target audio block.

use std::fmt;
use std::path::Path;

use crate::audio::{AudioError, SongAudio, TransferMonitor};
use crate::error::SectorError;
use crate::mutation::prepare_song_for_copy;
use crate::progress::{TransferController, TransferProgress};
use crate::sector::SectorSource;

/// Errors produced by [`copy_song`].
#[derive(Debug)]
pub enum SongCopyError {
    /// A sector read or write failed.
    Sector(SectorError),
    /// Audio geometry could not be built from the song metadata.
    Audio(AudioError),
    /// Source and target songs do not share the same audio format.
    IncompatibleGeometry,
    /// The source song does not have all of its required audio blocks.
    SourceIncomplete { required: u32, available: u32 },
    /// Source and target resolve to the same drive image.
    SourceIsTarget,
    /// The copy was cancelled by the caller.
    Cancelled,
}

impl fmt::Display for SongCopyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sector(error) => write!(f, "{error}"),
            Self::Audio(error) => write!(f, "{error}"),
            Self::IncompatibleGeometry => write!(
                f,
                "source and target songs have incompatible track counts, sample rates or bit depths"
            ),
            Self::SourceIncomplete {
                required,
                available,
            } => write!(
                f,
                "source song requires {required} audio blocks but only {available} are allocated"
            ),
            Self::SourceIsTarget => write!(f, "source and target are the same drive"),
            Self::Cancelled => write!(f, "transfer cancelled"),
        }
    }
}

impl std::error::Error for SongCopyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sector(error) => Some(error),
            Self::Audio(error) => Some(error),
            _ => None,
        }
    }
}

impl From<SectorError> for SongCopyError {
    fn from(value: SectorError) -> Self {
        Self::Sector(value)
    }
}

impl From<AudioError> for SongCopyError {
    fn from(value: AudioError) -> Self {
        match value {
            AudioError::Cancelled => Self::Cancelled,
            other => Self::Audio(other),
        }
    }
}

/// Summary of a completed song copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SongCopyReport {
    /// Number of verbatim audio blocks written.
    pub blocks: u32,
    /// Number of audio bytes written.
    pub bytes: u64,
}

fn same_path(left: &Path, right: &Path) -> bool {
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

fn geometry_compatible(source: &SongAudio, target: &SongAudio) -> bool {
    source.logical_channels() == target.logical_channels()
        && source.physical_channels() == target.physical_channels()
        && source.chanmult() == target.chanmult()
        && source.bits_per_sample() == target.bits_per_sample()
        && source.block_bytes() == target.block_bytes()
        && source.wamples_per_block() == target.wamples_per_block()
        && source.song().sample_rate == target.song().sample_rate
}

/// A song-to-song copy request.
///
/// Project and song indices are 1-based, matching the rest of the library and
/// the UI.
#[derive(Debug, Clone, Copy)]
pub struct SongCopyRequest<'a> {
    /// Source drive image path.
    pub source_image: &'a Path,
    /// Source project index, 1-based.
    pub source_project: usize,
    /// Source song index, 1-based.
    pub source_song: usize,
    /// Target drive image path.
    pub target_image: &'a Path,
    /// Target project index, 1-based.
    pub target_project: usize,
    /// Target song index, 1-based.
    pub target_song: usize,
}

/// Copy one song verbatim onto another drive.
///
/// The target song is reset first: its existing allocation is freed and fresh
/// blocks are allocated for the source length. Audio blocks are then read raw
/// from the source and written raw into the target, without sample conversion.
/// Locate points are not copied; the target keeps its own.
pub fn copy_song(
    request: SongCopyRequest<'_>,
    progress: Option<&dyn Fn(&TransferProgress)>,
    controller: Option<&TransferController>,
) -> Result<SongCopyReport, SongCopyError> {
    let SongCopyRequest {
        source_image,
        source_project,
        source_song,
        target_image,
        target_project,
        target_song,
    } = request;
    if same_path(source_image, target_image) {
        return Err(SongCopyError::SourceIsTarget);
    }

    let (source_audio, mut source_fst) =
        SongAudio::open(source_image, source_project, source_song)?;
    if !source_audio.is_complete() {
        return Err(SongCopyError::SourceIncomplete {
            required: source_audio.required_blocks(),
            available: source_audio.available_blocks(),
        });
    }

    let block_bytes = source_audio.block_bytes();
    let required = source_audio.required_blocks();
    let total_bytes = u64::from(required)
        .checked_mul(block_bytes as u64)
        .ok_or(SongCopyError::IncompatibleGeometry)?;

    let mut monitor = TransferMonitor::new(0, total_bytes, progress, controller);
    monitor.check()?;

    {
        let (target_audio, _target_fst) =
            SongAudio::open(target_image, target_project, target_song)?;
        if !geometry_compatible(&source_audio, &target_audio) {
            return Err(SongCopyError::IncompatibleGeometry);
        }
    }

    prepare_song_for_copy(
        target_image,
        target_project,
        target_song,
        source_audio.song().wamples,
    )?;

    let (target_audio, mut target_fst) =
        SongAudio::open_for_write(target_image, target_project, target_song)?;
    if target_audio.required_blocks() != required || target_audio.block_bytes() != block_bytes {
        return Err(SongCopyError::IncompatibleGeometry);
    }

    let mut buffer = vec![0u8; block_bytes];
    let source_sectors = source_audio.block_sectors();
    let target_sectors = target_audio.block_sectors();
    if source_sectors.len() < required as usize || target_sectors.len() < required as usize {
        return Err(SongCopyError::IncompatibleGeometry);
    }

    for index in 0..required as usize {
        monitor.check()?;
        let source_sector = source_sectors[index];
        let target_sector = target_sectors[index];
        source_fst
            .inner_mut()
            .read_sectors(source_sector, &mut buffer)?;
        target_fst
            .inner_mut()
            .write_sectors(target_sector, &buffer)?;
        monitor.advance(block_bytes as u64)?;
    }
    target_fst.inner_mut().sync()?;
    monitor.finish();

    Ok(SongCopyReport {
        blocks: required,
        bytes: total_bytes,
    })
}

#[cfg(test)]
mod tests;
