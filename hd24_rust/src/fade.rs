use std::fmt;
use std::path::Path;

use crate::audio::{AudioError, SongAudio};
use crate::error::SectorError;
use crate::fst::{LOCATE_EDIT_IN, LOCATE_EDIT_OUT, SongEntry, WordSwapSource};
use crate::mutation::locate_song;
use crate::pcm::{decode_be_sample, sample_bytes};
use crate::sector::SectorSource;
use crate::{OpenMode, open_sector_source};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FadeKind {
    In,
    Out,
}

impl FadeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::In => "Fade in",
            Self::Out => "Fade out",
        }
    }
}

#[derive(Debug)]
pub enum FadeError {
    Audio(AudioError),
    Sector(SectorError),
    ReadOnly,
    WriteProtected,
    InvalidRange(&'static str),
}

impl fmt::Display for FadeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Audio(error) => write!(formatter, "{error}"),
            Self::Sector(error) => write!(formatter, "{error}"),
            Self::ReadOnly => write!(formatter, "drive is read only"),
            Self::WriteProtected => write!(formatter, "song is write protected"),
            Self::InvalidRange(reason) => write!(formatter, "invalid fade range: {reason}"),
        }
    }
}

impl std::error::Error for FadeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Audio(error) => Some(error),
            Self::Sector(error) => Some(error),
            _ => None,
        }
    }
}

impl From<AudioError> for FadeError {
    fn from(value: AudioError) -> Self {
        Self::Audio(value)
    }
}

impl From<SectorError> for FadeError {
    fn from(value: SectorError) -> Self {
        Self::Sector(value)
    }
}

pub fn validated_range(
    edit_in: u32,
    edit_out: u32,
    song_wamples: u32,
) -> Result<(u32, u32), FadeError> {
    if edit_in >= edit_out {
        return Err(FadeError::InvalidRange("edit start is not before edit end"));
    }
    if edit_out > song_wamples {
        return Err(FadeError::InvalidRange("edit end exceeds song length"));
    }
    Ok((edit_in, edit_out))
}

pub fn fade_gain(kind: FadeKind, index: u64, len: u64) -> f32 {
    if len <= 1 {
        return 1.0;
    }
    let pos = index as f32 / (len - 1) as f32;
    match kind {
        FadeKind::In => pos,
        FadeKind::Out => 1.0 - pos,
    }
}

pub fn apply_fade_to_samples(
    samples: &mut [i32],
    kind: FadeKind,
    bits_per_sample: u16,
) -> Result<(), FadeError> {
    let _ = sample_bytes(bits_per_sample).ok_or(FadeError::Audio(
        AudioError::UnsupportedBitDepth(bits_per_sample as u8),
    ))?;
    let min = min_sample(bits_per_sample);
    let max = max_sample(bits_per_sample);
    let len = samples.len() as u64;
    for (index, sample) in samples.iter_mut().enumerate() {
        let gain = fade_gain(kind, index as u64, len);
        let scaled = ((*sample as f32) * gain).round() as i32;
        *sample = scaled.clamp(min, max);
    }
    Ok(())
}

fn min_sample(bits: u16) -> i32 {
    match bits {
        16 => i16::MIN as i32,
        24 => -(1 << 23),
        32 => i32::MIN,
        _ => i32::MIN,
    }
}

fn max_sample(bits: u16) -> i32 {
    match bits {
        16 => i16::MAX as i32,
        24 => (1 << 23) - 1,
        32 => i32::MAX,
        _ => i32::MAX,
    }
}

pub fn fade_track_wamples(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    track: u32,
    start_wample: u32,
    end_wample: u32,
    kind: FadeKind,
) -> Result<(), FadeError> {
    let mut source = open_sector_source(path, OpenMode::ReadWrite)?;
    fade_track_wamples_on_source(
        &mut source,
        project_index,
        song_index,
        track,
        start_wample,
        end_wample,
        kind,
    )
}

pub fn fade_track_wamples_on_source<S: SectorSource>(
    source: &mut S,
    project_index: usize,
    song_index: usize,
    track: u32,
    start_wample: u32,
    end_wample: u32,
    kind: FadeKind,
) -> Result<(), FadeError> {
    if project_index == 0 || song_index == 0 {
        return Err(FadeError::InvalidRange("indexes are one-based"));
    }
    let mut source = WordSwapSource::new(source);
    validate_writable(&source)?;
    let located = locate_song(&mut source, project_index, song_index)?;
    validate_song(&located.song)?;
    let (start_wample, end_wample) =
        validated_range(start_wample, end_wample, located.song.wamples)?;
    fade_track_on_source(&mut source, &located, track, start_wample, end_wample, kind)
}

pub fn fade_edit_range(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    tracks: &[u32],
    kind: FadeKind,
) -> Result<usize, FadeError> {
    let mut source = open_sector_source(path, OpenMode::ReadWrite)?;
    fade_edit_range_on_source(&mut source, project_index, song_index, tracks, kind)
}

pub fn fade_edit_range_on_source<S: SectorSource>(
    source: &mut S,
    project_index: usize,
    song_index: usize,
    tracks: &[u32],
    kind: FadeKind,
) -> Result<usize, FadeError> {
    if project_index == 0 || song_index == 0 {
        return Err(FadeError::InvalidRange("indexes are one-based"));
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
        .ok_or(FadeError::InvalidRange("edit start point is missing"))?;
    let edit_out = located
        .song
        .locate_points
        .get(LOCATE_EDIT_OUT)
        .map(|point| point.timecode)
        .ok_or(FadeError::InvalidRange("edit end point is missing"))?;
    let (start_wample, end_wample) = validated_range(edit_in, edit_out, located.song.wamples)?;
    for &track in tracks {
        fade_track_on_source(&mut source, &located, track, start_wample, end_wample, kind)?;
    }
    Ok(tracks.len())
}

fn validate_writable<S: SectorSource>(source: &WordSwapSource<S>) -> Result<(), FadeError> {
    if !source.is_writable() {
        return Err(FadeError::ReadOnly);
    }
    Ok(())
}

fn validate_song(song: &SongEntry) -> Result<(), FadeError> {
    if song.is_write_protected() {
        return Err(FadeError::WriteProtected);
    }
    Ok(())
}

fn fade_track_on_source<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    located: &crate::mutation::WritableSong,
    track: u32,
    start_wample: u32,
    end_wample: u32,
    kind: FadeKind,
) -> Result<(), FadeError> {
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
        return Err(FadeError::InvalidRange("audio block has no wamples"));
    }
    let total_wamples = (end_wample - start_wample) as u64;
    let chanmult = if located.song.sample_rate > 48_000 {
        2u64
    } else {
        1u64
    };
    let total_samples = total_wamples * chanmult;
    let bits = audio.bits_per_sample();
    let width = sample_bytes(bits).ok_or(AudioError::UnsupportedBitDepth(bits as u8))?;

    let mut processed_wamples = 0u64;
    let mut pos = start_wample;
    while pos < end_wample {
        let take = (end_wample - pos).min(block_wamples);
        let bytes = audio.read_track_wamples(source.inner_mut(), track, pos, take)?;
        if !bytes.len().is_multiple_of(width) {
            return Err(FadeError::InvalidRange("sample buffer is not aligned"));
        }
        let mut samples: Vec<i32> = bytes
            .chunks_exact(width)
            .map(|chunk| {
                decode_be_sample(chunk, bits).ok_or(FadeError::Audio(
                    AudioError::UnsupportedBitDepth(bits as u8),
                ))
            })
            .collect::<Result<_, _>>()?;
        for (index, sample) in samples.iter_mut().enumerate() {
            let global = processed_wamples * chanmult + index as u64;
            let gain = fade_gain(kind, global, total_samples);
            let min = min_sample(bits);
            let max = max_sample(bits);
            let scaled = ((*sample as f32) * gain).round() as i32;
            *sample = scaled.clamp(min, max);
        }
        audio.write_track_wamples(source.inner_mut(), track, pos, &samples)?;
        processed_wamples += take as u64;
        pos += take;
    }
    Ok(())
}

#[cfg(test)]
#[path = "fade/tests.rs"]
mod tests;
