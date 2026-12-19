//! Replace selected tracks with clipboard audio at the playback cursor.

use std::fmt;
use std::io;
use std::path::PathBuf;

use crate::audio::{AudioError, SongAudio};
use crate::error::SectorError;
use crate::fst::WordSwapSource;
use crate::mutation::{locate_song, set_song_length_on_source};
use crate::pcm_input::{InputError, PcmInput, read_pcm_input_file};
use crate::progress::TransferProgress;
use crate::sector::SectorSource;

pub const REPLACE_CROSSFADE_MS: u64 = 10;

const I24_MAX: i32 = 8_388_607;
const PROGRESS_CHUNK_SAMPLES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaceRequest {
    pub project: usize,
    pub song: usize,
    pub tracks: Vec<u32>,
    pub start_wample: u32,
    pub clipboard: PathBuf,
    pub clipboard_channels: u16,
    pub crossfade: bool,
}

#[derive(Debug)]
pub enum ReplaceError {
    NoSelectedTracks,
    NoClipboard,
    InvalidClipboard(&'static str),
    RateMismatch { clipboard: u32, song: u32 },
    ChannelMismatch { tracks: usize, channels: u16 },
    ReadOnly,
    WriteProtected,
    LengthOverflow,
    Input(InputError),
    Audio(AudioError),
    Sector(SectorError),
}

impl fmt::Display for ReplaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSelectedTracks => write!(f, "No tracks selected for Replace"),
            Self::NoClipboard => write!(f, "No clipboard"),
            Self::InvalidClipboard(reason) => write!(f, "Clipboard is invalid: {reason}"),
            Self::RateMismatch { clipboard, song } => write!(
                f,
                "Clipboard sample rate {clipboard} does not match song sample rate {song}"
            ),
            Self::ChannelMismatch { tracks, channels } => write!(
                f,
                "Selected track count {tracks} is not a multiple of clipboard channel count {channels}"
            ),
            Self::ReadOnly => write!(f, "Drive is read only"),
            Self::WriteProtected => write!(f, "Song is write protected"),
            Self::LengthOverflow => write!(f, "Replace would exceed the maximum song length"),
            Self::Input(error) => write!(f, "{error}"),
            Self::Audio(error) => write!(f, "{error}"),
            Self::Sector(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ReplaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Input(error) => Some(error),
            Self::Audio(error) => Some(error),
            Self::Sector(error) => Some(error),
            _ => None,
        }
    }
}

impl From<AudioError> for ReplaceError {
    fn from(error: AudioError) -> Self {
        Self::Audio(error)
    }
}

impl From<SectorError> for ReplaceError {
    fn from(error: SectorError) -> Self {
        Self::Sector(error)
    }
}

pub fn crossfade_wamples(sample_rate: u32, chanmult: u32) -> usize {
    let millis = u64::from(sample_rate).saturating_mul(REPLACE_CROSSFADE_MS) / 1_000;
    let width = u64::from(chanmult.max(1));
    let count = millis / width;
    usize::try_from(count.max(1)).unwrap_or(usize::MAX)
}

pub fn replace_clipboard_on_source<S: SectorSource>(
    source: &mut S,
    request: &ReplaceRequest,
) -> Result<usize, ReplaceError> {
    replace_clipboard_on_source_with_progress(source, request, None::<fn(&TransferProgress)>)
}

/// Replace selected tracks and report completion after each track.
pub fn replace_clipboard_on_source_with_progress<S, F>(
    source: &mut S,
    request: &ReplaceRequest,
    mut on_progress: Option<F>,
) -> Result<usize, ReplaceError>
where
    S: SectorSource,
    F: FnMut(&TransferProgress),
{
    if request.tracks.is_empty() {
        return Err(ReplaceError::NoSelectedTracks);
    }
    let channels = usize::from(request.clipboard_channels);
    if channels == 0 {
        return Err(ReplaceError::InvalidClipboard("clipboard has no channels"));
    }
    if !request.tracks.len().is_multiple_of(channels) {
        return Err(ReplaceError::ChannelMismatch {
            tracks: request.tracks.len(),
            channels: request.clipboard_channels,
        });
    }
    if !source.is_writable() {
        return Err(ReplaceError::ReadOnly);
    }

    let input = read_clipboard(&request.clipboard, request.clipboard_channels)?;
    let mut fst = WordSwapSource::new(source);
    let located = locate_song(&mut fst, request.project, request.song)?;
    if located.song.is_write_protected() {
        return Err(ReplaceError::WriteProtected);
    }
    if input.sample_rate != located.song.sample_rate {
        return Err(ReplaceError::RateMismatch {
            clipboard: input.sample_rate,
            song: located.song.sample_rate,
        });
    }

    let audio = SongAudio::new(
        located.superblock,
        located.song.clone(),
        located.allocation.clone(),
    )?;
    let chanmult = audio.chanmult();
    let old_wamples = located.song.wamples;
    let clip_wamples = clip_wamples(&input, chanmult)?;
    let end_wample = request
        .start_wample
        .checked_add(clip_wamples)
        .ok_or(ReplaceError::LengthOverflow)?;

    if end_wample > old_wamples {
        set_song_length_on_source(&mut fst, request.project, request.song, end_wample, true)?;
    }

    let located = locate_song(&mut fst, request.project, request.song)?;
    let audio = SongAudio::new(
        located.superblock,
        located.song.clone(),
        located.allocation.clone(),
    )?;

    if old_wamples < request.start_wample {
        let gap = request.start_wample - old_wamples;
        for track in &request.tracks {
            audio.silence_track_wamples(fst.inner_mut(), *track, old_wamples, gap)?;
        }
    }

    let fade = crossfade_wamples(located.song.sample_rate, chanmult);
    let bounds = BlendBounds {
        start: request.start_wample,
        old_wamples,
        end_wample,
    };
    let samples_per_track = (clip_wamples as usize).saturating_mul(chanmult as usize);
    let total =
        u64::try_from(samples_per_track.saturating_mul(request.tracks.len())).unwrap_or(u64::MAX);
    let mut reporter = ProgressReporter {
        completed: 0,
        total,
        callback: on_progress.as_mut(),
    };
    reporter.report();
    for (index, track) in request.tracks.iter().enumerate() {
        let source_channel = index % channels;
        let samples = track_samples(&input, source_channel, chanmult, clip_wamples);
        let samples = if request.crossfade {
            blend_edges(&audio, &mut fst, *track, &bounds, fade, samples)?
        } else {
            samples
        };
        write_track_samples_with_progress(
            &audio,
            &mut fst,
            *track,
            request.start_wample,
            &samples,
            chanmult,
            &mut reporter,
        )?;
    }

    Ok(request.tracks.len())
}

struct ProgressReporter<'a, F> {
    completed: u64,
    total: u64,
    callback: Option<&'a mut F>,
}

impl<F: FnMut(&TransferProgress)> ProgressReporter<'_, F> {
    fn report(&mut self) {
        if let Some(callback) = self.callback.as_mut() {
            callback(&TransferProgress {
                completed_bytes: self.completed,
                total_bytes: self.total,
            });
        }
    }

    fn add_samples(&mut self, samples: usize) {
        self.completed = self.completed.saturating_add(samples as u64);
        self.report();
    }
}

fn write_track_samples_with_progress<S, F>(
    audio: &SongAudio,
    fst: &mut WordSwapSource<S>,
    track: u32,
    start_wample: u32,
    samples: &[i32],
    chanmult: u32,
    reporter: &mut ProgressReporter<'_, F>,
) -> Result<(), ReplaceError>
where
    S: SectorSource,
    F: FnMut(&TransferProgress),
{
    let width = usize::try_from(chanmult.max(1)).unwrap_or(usize::MAX);
    let chunk_samples = (PROGRESS_CHUNK_SAMPLES / width).max(1) * width;
    let mut offset = 0;
    loop {
        if offset >= samples.len() {
            return Ok(());
        }
        let take = (samples.len() - offset).min(chunk_samples);
        let chunk = &samples[offset..offset + take];
        let wample_offset =
            u32::try_from(offset / width).map_err(|_| ReplaceError::LengthOverflow)?;
        let chunk_start = start_wample
            .checked_add(wample_offset)
            .ok_or(ReplaceError::LengthOverflow)?;
        audio.write_track_wamples(fst.inner_mut(), track, chunk_start, chunk)?;
        offset += take;
        reporter.add_samples(take);
    }
}

fn read_clipboard(path: &std::path::Path, channels: u16) -> Result<PcmInput, ReplaceError> {
    let input = match read_pcm_input_file(path) {
        Ok(input) => input,
        Err(InputError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ReplaceError::NoClipboard);
        }
        Err(InputError::Io(error)) => return Err(ReplaceError::Input(InputError::Io(error))),
        Err(_) => {
            return Err(ReplaceError::InvalidClipboard(
                "clipboard is not a valid audio file",
            ));
        }
    };
    if input.channels == 0 || input.channels != channels {
        return Err(ReplaceError::InvalidClipboard(
            "clipboard channel count is invalid",
        ));
    }
    Ok(input)
}

fn clip_wamples(input: &PcmInput, chanmult: u32) -> Result<u32, ReplaceError> {
    let frames = input.frames().div_ceil(chanmult as usize);
    u32::try_from(frames).map_err(|_| ReplaceError::LengthOverflow)
}

fn track_samples(input: &PcmInput, channel: usize, chanmult: u32, wamples: u32) -> Vec<i32> {
    let width = chanmult as usize;
    let required = (wamples as usize).saturating_mul(width);
    let mut samples = Vec::with_capacity(required);
    for frame in input.samples.chunks_exact(usize::from(input.channels)) {
        if samples.len() >= required {
            break;
        }
        samples.push(frame[channel]);
    }
    samples.resize(required, 0);
    samples
}

struct BlendBounds {
    start: u32,
    old_wamples: u32,
    end_wample: u32,
}

fn blend_edges<S: SectorSource>(
    audio: &SongAudio,
    source: &mut WordSwapSource<S>,
    track: u32,
    bounds: &BlendBounds,
    fade: usize,
    mut samples: Vec<i32>,
) -> Result<Vec<i32>, ReplaceError> {
    let head = if bounds.start < bounds.old_wamples {
        fade.min(samples.len())
            .min((bounds.old_wamples - bounds.start) as usize)
    } else {
        0
    };
    let tail = if bounds.end_wample <= bounds.old_wamples {
        fade.min(samples.len().saturating_sub(head))
    } else {
        0
    };

    if head == 0 && tail == 0 {
        return Ok(samples);
    }

    if tail > 0 {
        let begin = samples.len() - tail;
        let old = audio.read_track_samples(
            source.inner_mut(),
            track,
            bounds.start + begin as u32,
            tail as u32,
        )?;
        for (index, value) in samples[begin..].iter_mut().enumerate() {
            let gain = 1.0 - index as f64 / tail.saturating_sub(1) as f64;
            *value = mix(old[index], *value, gain);
        }
    }
    if head > 0 {
        let old = audio.read_track_samples(source.inner_mut(), track, bounds.start, head as u32)?;
        for (index, value) in samples[..head].iter_mut().enumerate() {
            let gain = index as f64 / head.saturating_sub(1) as f64;
            *value = mix(old[index], *value, gain);
        }
    }

    Ok(samples)
}

fn mix(old: i32, new: i32, gain: f64) -> i32 {
    let gain = gain.clamp(0.0, 1.0);
    let value = f64::from(old) * (1.0 - gain) + f64::from(new) * gain;
    value.round().clamp(f64::from(-I24_MAX), f64::from(I24_MAX)) as i32
}

#[cfg(test)]
#[path = "replace/tests.rs"]
mod tests;
