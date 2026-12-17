use std::fmt;
use std::path::Path;

use crate::audio::{AudioError, SongAudio};
use crate::error::SectorError;
use crate::fst::{LOCATE_EDIT_IN, LOCATE_EDIT_OUT, SongEntry, WordSwapSource};
use crate::mutation::locate_song;
use crate::pcm::{decode_be_sample, sample_bytes};
use crate::sector::SectorSource;
use crate::{OpenMode, open_sector_source};

#[derive(Debug)]
pub enum ReverseError {
    Audio(AudioError),
    Sector(SectorError),
    ReadOnly,
    WriteProtected,
    InvalidRange(&'static str),
}

impl fmt::Display for ReverseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Audio(error) => write!(formatter, "{error}"),
            Self::Sector(error) => write!(formatter, "{error}"),
            Self::ReadOnly => write!(formatter, "drive is read only"),
            Self::WriteProtected => write!(formatter, "song is write protected"),
            Self::InvalidRange(reason) => write!(formatter, "invalid reverse range: {reason}"),
        }
    }
}

impl std::error::Error for ReverseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Audio(error) => Some(error),
            Self::Sector(error) => Some(error),
            _ => None,
        }
    }
}

impl From<AudioError> for ReverseError {
    fn from(value: AudioError) -> Self {
        Self::Audio(value)
    }
}

impl From<SectorError> for ReverseError {
    fn from(value: SectorError) -> Self {
        Self::Sector(value)
    }
}

pub fn validated_range(
    edit_in: u32,
    edit_out: u32,
    song_wamples: u32,
) -> Result<(u32, u32), ReverseError> {
    if edit_in >= edit_out {
        return Err(ReverseError::InvalidRange(
            "edit start is not before edit end",
        ));
    }
    if edit_out > song_wamples {
        return Err(ReverseError::InvalidRange("edit end exceeds song length"));
    }
    Ok((edit_in, edit_out))
}

pub fn reverse_samples(samples: &mut [i32]) {
    samples.reverse();
}

pub fn reverse_track_wamples(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    track: u32,
    start_wample: u32,
    end_wample: u32,
) -> Result<(), ReverseError> {
    let mut source = open_sector_source(path, OpenMode::ReadWrite)?;
    reverse_track_wamples_on_source(
        &mut source,
        project_index,
        song_index,
        track,
        start_wample,
        end_wample,
    )
}

pub fn reverse_track_wamples_on_source<S: SectorSource>(
    source: &mut S,
    project_index: usize,
    song_index: usize,
    track: u32,
    start_wample: u32,
    end_wample: u32,
) -> Result<(), ReverseError> {
    if project_index == 0 || song_index == 0 {
        return Err(ReverseError::InvalidRange("indexes are one-based"));
    }
    let mut source = WordSwapSource::new(source);
    validate_writable(&source)?;
    let located = locate_song(&mut source, project_index, song_index)?;
    validate_song(&located.song)?;
    let (start_wample, end_wample) =
        validated_range(start_wample, end_wample, located.song.wamples)?;
    reverse_track_on_source(&mut source, &located, track, start_wample, end_wample)
}

pub fn reverse_edit_range(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    tracks: &[u32],
) -> Result<usize, ReverseError> {
    let mut source = open_sector_source(path, OpenMode::ReadWrite)?;
    reverse_edit_range_on_source(&mut source, project_index, song_index, tracks)
}

pub fn reverse_edit_range_on_source<S: SectorSource>(
    source: &mut S,
    project_index: usize,
    song_index: usize,
    tracks: &[u32],
) -> Result<usize, ReverseError> {
    if project_index == 0 || song_index == 0 {
        return Err(ReverseError::InvalidRange("indexes are one-based"));
    }
    let mut source = WordSwapSource::new(source);
    validate_writable(&source)?;
    let located = locate_song(&mut source, project_index, song_index)?;
    validate_song(&located.song)?;
    let edit_in = located
        .song
        .locate_points
        .get(LOCATE_EDIT_IN)
        .map(|point| point.timecode)
        .ok_or(ReverseError::InvalidRange("edit start point is missing"))?;
    let edit_out = located
        .song
        .locate_points
        .get(LOCATE_EDIT_OUT)
        .map(|point| point.timecode)
        .ok_or(ReverseError::InvalidRange("edit end point is missing"))?;
    let (start_wample, end_wample) = validated_range(edit_in, edit_out, located.song.wamples)?;
    for &track in tracks {
        reverse_track_on_source(&mut source, &located, track, start_wample, end_wample)?;
    }
    Ok(tracks.len())
}

fn validate_writable<S: SectorSource>(source: &WordSwapSource<S>) -> Result<(), ReverseError> {
    if !source.is_writable() {
        return Err(ReverseError::ReadOnly);
    }
    Ok(())
}

fn validate_song(song: &SongEntry) -> Result<(), ReverseError> {
    if song.is_write_protected() {
        return Err(ReverseError::WriteProtected);
    }
    Ok(())
}

fn reverse_track_on_source<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    located: &crate::mutation::WritableSong,
    track: u32,
    start_wample: u32,
    end_wample: u32,
) -> Result<(), ReverseError> {
    validate_writable(source)?;
    validate_song(&located.song)?;
    validated_range(start_wample, end_wample, located.song.wamples)?;
    let audio = SongAudio::new(
        located.superblock,
        located.song.clone(),
        located.allocation.clone(),
    )?;
    let block_wamples = audio.wamples_per_block();
    if block_wamples == 0 {
        return Err(ReverseError::InvalidRange("audio block has no wamples"));
    }
    let pair_wamples = block_wamples
        .checked_mul(2)
        .ok_or(ReverseError::InvalidRange("audio block size overflows"))?;

    let mut left = start_wample;
    let mut right = end_wample;
    while right - left >= pair_wamples {
        let mut head = read_samples(&audio, source.inner_mut(), track, left, block_wamples)?;
        let tail_start = right - block_wamples;
        let mut tail = read_samples(&audio, source.inner_mut(), track, tail_start, block_wamples)?;
        reverse_samples(&mut head);
        reverse_samples(&mut tail);
        audio.write_track_wamples(source.inner_mut(), track, left, &tail)?;
        audio.write_track_wamples(source.inner_mut(), track, tail_start, &head)?;
        left += block_wamples;
        right -= block_wamples;
    }

    let remaining = right - left;
    if remaining > 0 {
        let mut middle = read_samples(&audio, source.inner_mut(), track, left, remaining)?;
        reverse_samples(&mut middle);
        audio.write_track_wamples(source.inner_mut(), track, left, &middle)?;
    }
    Ok(())
}

fn read_samples<S: SectorSource>(
    audio: &SongAudio,
    source: &mut S,
    track: u32,
    start_wample: u32,
    count: u32,
) -> Result<Vec<i32>, ReverseError> {
    let width = sample_bytes(audio.bits_per_sample()).ok_or(AudioError::UnsupportedBitDepth(
        audio.bits_per_sample() as u8,
    ))?;
    let bytes = audio.read_track_wamples(source, track, start_wample, count)?;
    if !bytes.len().is_multiple_of(width) {
        return Err(ReverseError::InvalidRange("sample buffer is not aligned"));
    }
    bytes
        .chunks_exact(width)
        .map(|chunk| {
            decode_be_sample(chunk, audio.bits_per_sample()).ok_or(ReverseError::Audio(
                AudioError::UnsupportedBitDepth(audio.bits_per_sample() as u8),
            ))
        })
        .collect()
}

#[cfg(test)]
#[path = "reverse/tests.rs"]
mod tests;
