//! Click-track generation over an edit range.

use std::fmt;
use std::path::Path;

use crate::audio::{AudioError, SongAudio};
use crate::error::SectorError;
use crate::fst::{LOCATE_EDIT_IN, LOCATE_EDIT_OUT, WordSwapSource};
use crate::mutation::locate_song;
use crate::pcm::sample_bytes;
use crate::sector::SectorSource;
use crate::{OpenMode, open_sector_source};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClickParams {
    pub start_bpm: f32,
    pub end_bpm: f32,
    pub beats_per_bar: u32,
    pub beat_unit: u32,
    pub subdivision: u32,
}

impl Default for ClickParams {
    fn default() -> Self {
        Self {
            start_bpm: 120.0,
            end_bpm: 120.0,
            beats_per_bar: 4,
            beat_unit: 4,
            subdivision: 1,
        }
    }
}

#[derive(Debug)]
pub enum ClickError {
    Audio(AudioError),
    Sector(SectorError),
    ReadOnly,
    WriteProtected,
    InvalidRange(&'static str),
    InvalidParams(&'static str),
}

impl fmt::Display for ClickError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Audio(e) => write!(f, "{e}"),
            Self::Sector(e) => write!(f, "{e}"),
            Self::ReadOnly => write!(f, "drive is read only"),
            Self::WriteProtected => write!(f, "song is write protected"),
            Self::InvalidRange(r) => write!(f, "invalid click range: {r}"),
            Self::InvalidParams(r) => write!(f, "invalid click params: {r}"),
        }
    }
}

impl std::error::Error for ClickError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Audio(e) => Some(e),
            Self::Sector(e) => Some(e),
            _ => None,
        }
    }
}

impl From<AudioError> for ClickError {
    fn from(v: AudioError) -> Self {
        Self::Audio(v)
    }
}
impl From<SectorError> for ClickError {
    fn from(v: SectorError) -> Self {
        Self::Sector(v)
    }
}

pub fn validated_range(
    edit_in: u32,
    edit_out: u32,
    song_wamples: u32,
) -> Result<(u32, u32), ClickError> {
    if edit_in >= edit_out {
        return Err(ClickError::InvalidRange(
            "edit start is not before edit end",
        ));
    }
    if edit_out > song_wamples {
        return Err(ClickError::InvalidRange("edit end exceeds song length"));
    }
    Ok((edit_in, edit_out))
}

pub fn validate_params(params: &ClickParams) -> Result<(), ClickError> {
    if !params.start_bpm.is_finite() || params.start_bpm <= 0.0 || params.start_bpm > 999.0 {
        return Err(ClickError::InvalidParams("start bpm must be > 0"));
    }
    if !params.end_bpm.is_finite() || params.end_bpm <= 0.0 || params.end_bpm > 999.0 {
        return Err(ClickError::InvalidParams("end bpm must be > 0"));
    }
    if params.beats_per_bar == 0 || params.beats_per_bar > 32 {
        return Err(ClickError::InvalidParams("beats per bar must be 1..=32"));
    }
    if !matches!(params.beat_unit, 1 | 2 | 4 | 8 | 16 | 32) {
        return Err(ClickError::InvalidParams("beat unit must be 1,2,4,8,16,32"));
    }
    if params.subdivision == 0 || params.subdivision > 16 {
        return Err(ClickError::InvalidParams("subdivision must be 1..=16"));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickLevel {
    Accent,
    Beat,
    Subdivision,
}

fn level_gain(level: ClickLevel) -> f32 {
    match level {
        ClickLevel::Accent => 0.95,
        ClickLevel::Beat => 0.70,
        ClickLevel::Subdivision => 0.35,
    }
}

fn level_freq(level: ClickLevel) -> f32 {
    match level {
        ClickLevel::Accent => 1760.0,
        ClickLevel::Beat => 1320.0,
        ClickLevel::Subdivision => 880.0,
    }
}

/// Compute beat interval in wamples at a given position using linear BPM slope.
pub fn beat_interval_wamples(
    sample_rate: u32,
    start_bpm: f32,
    end_bpm: f32,
    range_wamples: u32,
    pos_in_range: u32,
    subdivision: u32,
) -> u32 {
    let sr = sample_rate.max(1) as f32;
    let len = range_wamples.max(1) as f32;
    let t = (pos_in_range as f32 / len).clamp(0.0, 1.0);
    let bpm = start_bpm + (end_bpm - start_bpm) * t;
    let bpm = if bpm.is_finite() && bpm > 0.0 {
        bpm
    } else {
        120.0
    };
    let beat_sec = 60.0 / bpm;
    let sub_sec = beat_sec / subdivision.max(1) as f32;
    (sub_sec * sr).max(1.0).round() as u32
}

/// Generate click sample value at sample offset within a click sound.
pub fn click_sample(offset: u32, duration: u32, sample_rate: u32, level: ClickLevel) -> i32 {
    if offset >= duration || duration == 0 {
        return 0;
    }
    let sr = sample_rate.max(1) as f32;
    let t = offset as f32 / sr;
    let freq = level_freq(level);
    let phase = 2.0 * std::f32::consts::PI * freq * t;
    let env = 1.0 - (offset as f32 / duration as f32);
    let env = env * env;
    // mix sine+impulse-ish attack to avoid zero at t=0
    let wave = 0.8 * phase.sin() + 0.2 * (phase * 2.0).sin();
    let v = wave * env * level_gain(level);
    let max = ((1i32 << 23) - 1) as f32;
    (v * max).round().clamp(-(1 << 23) as f32, max) as i32
}

/// Render a click track into a buffer of mono samples for the given range length.
pub fn render_clicks(
    sample_rate: u32,
    range_wamples: u32,
    params: &ClickParams,
) -> Result<Vec<i32>, ClickError> {
    validate_params(params)?;
    let mut out = vec![0i32; range_wamples as usize];
    let click_dur = ((sample_rate.max(1) as f32) * 0.004).max(1.0).round() as u32; // 4ms
    let mut pos: u32 = 0;
    let mut step_index: u64 = 0;
    let sub = params.subdivision.max(1);
    while pos < range_wamples {
        let level = if !step_index.is_multiple_of(sub as u64) {
            ClickLevel::Subdivision
        } else {
            let beat_index = step_index / sub as u64;
            if beat_index.is_multiple_of(params.beats_per_bar.max(1) as u64) {
                ClickLevel::Accent
            } else {
                ClickLevel::Beat
            }
        };
        let end = (pos + click_dur).min(range_wamples);
        let mut i = pos;
        while i < end {
            let Some(slot) = out.get_mut(i as usize) else {
                break;
            };
            *slot = click_sample(i - pos, click_dur, sample_rate, level);
            i += 1;
        }
        let interval = beat_interval_wamples(
            sample_rate,
            params.start_bpm,
            params.end_bpm,
            range_wamples,
            pos,
            sub,
        );
        let next = pos.saturating_add(interval);
        if next <= pos {
            break;
        }
        pos = next;
        step_index += 1;
    }
    Ok(out)
}

pub fn generate_click_track_on_source<S: SectorSource>(
    source: &mut S,
    project_index: usize,
    song_index: usize,
    tracks: &[u32],
    params: &ClickParams,
) -> Result<usize, ClickError> {
    if project_index == 0 || song_index == 0 {
        return Err(ClickError::InvalidRange("indexes are one-based"));
    }
    validate_params(params)?;
    let mut source = WordSwapSource::new(source);
    if !source.is_writable() {
        return Err(ClickError::ReadOnly);
    }
    let located = locate_song(&mut source, project_index, song_index)?;
    if located.song.is_write_protected() {
        return Err(ClickError::WriteProtected);
    }
    let edit_in = located
        .song
        .locate_points
        .get(LOCATE_EDIT_IN)
        .map(|point| point.timecode)
        .ok_or(ClickError::InvalidRange("edit start point is missing"))?;
    let edit_out = located
        .song
        .locate_points
        .get(LOCATE_EDIT_OUT)
        .map(|point| point.timecode)
        .ok_or(ClickError::InvalidRange("edit end point is missing"))?;
    let (start_wample, end_wample) = validated_range(edit_in, edit_out, located.song.wamples)?;
    let range = end_wample - start_wample;
    let audio = SongAudio::new(
        located.superblock,
        located.song.clone(),
        located.allocation.clone(),
    )?;
    let bits = audio.bits_per_sample();
    let _ = sample_bytes(bits).ok_or(AudioError::UnsupportedBitDepth(bits as u8))?;
    let chanmult = if located.song.sample_rate > 48_000 {
        2u32
    } else {
        1u32
    };
    let mono = render_clicks(located.song.sample_rate, range, params)?;
    let mut samples = Vec::with_capacity(mono.len() * chanmult as usize);
    for sample in mono {
        for _ in 0..chanmult {
            samples.push(sample);
        }
    }
    // write in blocks
    let block_wamples = audio.wamples_per_block().max(1);
    let mut pos: u32 = 0;
    while pos < range {
        let take = (range - pos).min(block_wamples);
        let sample_start = (pos as usize) * (chanmult as usize);
        let sample_end = ((pos + take) as usize) * (chanmult as usize);
        let chunk = samples
            .get(sample_start..sample_end)
            .ok_or(ClickError::InvalidRange("click buffer overflow"))?;
        for &track in tracks {
            if track >= located.song.logical_channels() {
                return Err(ClickError::Audio(AudioError::TrackOutOfRange {
                    track,
                    tracks: located.song.logical_channels(),
                }));
            }
            audio.write_track_wamples(source.inner_mut(), track, start_wample + pos, chunk)?;
        }
        pos += take;
    }
    Ok(tracks.len())
}

pub fn generate_click_track(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    tracks: &[u32],
    params: &ClickParams,
) -> Result<usize, ClickError> {
    let mut source = open_sector_source(path, OpenMode::ReadWrite)?;
    generate_click_track_on_source(&mut source, project_index, song_index, tracks, params)
}

#[cfg(test)]
#[path = "click/tests.rs"]
mod tests;
