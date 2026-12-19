//! Clipboard storage for region Copy/Copy Mix/Replace operations.
//!
//! Copy writes one multitrack 24-bit PCM WAV file, while Copy Mix writes one
//! stereo 32-bit float WAV file, into a temporary directory. The file is staged
//! under a unique name and renamed into place so a failed copy never leaves a
//! half-written clipboard.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::MixerState;
use crate::progress::TransferProgress;
use crate::reverse::{ReverseError, validated_range};
use crate::transfer::{
    CopyFormat, CopyOptions, TransferError, copy_to_pc_with_progress, plan_copy,
};

/// Name of the clipboard directory inside the system temp directory.
pub const CLIPBOARD_DIR_NAME: &str = "hd24tools_clipboard";
/// Name of the single clipboard WAV file.
pub const CLIPBOARD_FILENAME: &str = "clipboard.wav";
/// Largest clipboard WAV the Copy operation will produce.
pub const MAX_CLIPBOARD_BYTES: u64 = 1024 * 1024 * 1024;

const WAV_HEADER_BYTES: u64 = 44;
const BYTES_PER_SAMPLE: u64 = 3;
const MIX_BYTES_PER_SAMPLE: u64 = 4;
const HIGH_RATE_THRESHOLD: u32 = 88_200;

/// A completed clipboard entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clipboard {
    /// Path of the WAV file holding the copied audio.
    pub path: PathBuf,
    /// Number of interleaved channels in the file.
    pub channels: u16,
}

/// Parameters for one region-to-clipboard copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyRequest {
    /// Path of the HD24 drive image.
    pub image: PathBuf,
    /// One-based project index.
    pub project: usize,
    /// One-based song index within the project.
    pub song: usize,
    /// One entry per track; index zero is track 1.
    pub tracks: Vec<bool>,
    /// First wample to copy, inclusive.
    pub start_wample: u32,
    /// Last wample to copy, exclusive.
    pub end_wample: u32,
    /// Total song length in wamples, used for range validation.
    pub song_wamples: u32,
    /// Song sample rate, used to size high-rate interleaved audio.
    pub sample_rate: u32,
    /// Directory that receives the clipboard WAV.
    pub output_dir: PathBuf,
}

/// Errors raised while copying a region to the clipboard.
#[derive(Debug)]
pub enum ClipboardError {
    /// No track checkboxes were selected.
    NoSelectedTracks,
    /// The edit range is missing or invalid.
    InvalidRange(&'static str),
    /// An unexpected validation error occurred.
    Message(String),
    /// The WAV would be larger than [`MAX_CLIPBOARD_BYTES`].
    TooLong,
    /// The transfer produced an unexpected number of files.
    UnexpectedFileCount(usize),
    /// Filesystem error.
    Io(io::Error),
    /// Error from the underlying transfer engine.
    Transfer(TransferError),
}

impl fmt::Display for ClipboardError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSelectedTracks => write!(formatter, "no tracks selected for Copy"),
            Self::InvalidRange(reason) => write!(formatter, "invalid edit range: {reason}"),
            Self::Message(message) => write!(formatter, "{message}"),
            Self::TooLong => write!(formatter, "Copy of data is too long"),
            Self::UnexpectedFileCount(count) => {
                write!(formatter, "Copy produced {count} file(s) instead of one")
            }
            Self::Io(error) => write!(formatter, "{error}"),
            Self::Transfer(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for ClipboardError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Transfer(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for ClipboardError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<TransferError> for ClipboardError {
    fn from(value: TransferError) -> Self {
        Self::Transfer(value)
    }
}

/// Directory holding the session clipboard.
pub fn clipboard_dir() -> PathBuf {
    std::env::temp_dir().join(CLIPBOARD_DIR_NAME)
}

/// Path of the session clipboard WAV file.
pub fn clipboard_path() -> PathBuf {
    clipboard_dir().join(CLIPBOARD_FILENAME)
}

/// Remove the session clipboard WAV, ignoring a missing file.
pub fn clear_clipboard() -> io::Result<()> {
    clear_clipboard_at(clipboard_dir())
}

/// Remove a clipboard WAV from `dir`, ignoring a missing file.
pub fn clear_clipboard_at(dir: impl AsRef<Path>) -> io::Result<()> {
    let path = dir.as_ref().join(CLIPBOARD_FILENAME);
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Samples per wample for a song at `sample_rate`.
pub fn sample_multiplier(sample_rate: u32) -> u32 {
    if sample_rate >= HIGH_RATE_THRESHOLD {
        2
    } else {
        1
    }
}

/// Size of a 24-bit multichannel WAV for `wamples` frames.
pub fn estimated_bytes(wamples: u32, multiplier: u32, channels: u16, bytes_per_sample: u64) -> u64 {
    u64::from(wamples)
        .saturating_mul(u64::from(multiplier))
        .saturating_mul(u64::from(channels))
        .saturating_mul(bytes_per_sample)
        .saturating_add(WAV_HEADER_BYTES)
}

/// Whether an estimated clipboard size is above the one gibibyte limit.
pub fn exceeds_size_limit(bytes: u64) -> bool {
    bytes > MAX_CLIPBOARD_BYTES
}

#[derive(Clone, Copy)]
enum ClipboardSource<'a> {
    Tracks,
    Mix(&'a MixerState),
}

/// Copy one edit range of selected tracks into a single clipboard WAV.
pub fn copy_region_to_clipboard(
    request: &CopyRequest,
    progress: Option<&dyn Fn(&TransferProgress)>,
) -> Result<Clipboard, ClipboardError> {
    copy_to_clipboard(request, ClipboardSource::Tracks, progress)
}

/// Copy one edit range as a stereo mix with unselected tracks muted.
pub fn copy_mix_to_clipboard(
    request: &CopyRequest,
    mixer: &MixerState,
    progress: Option<&dyn Fn(&TransferProgress)>,
) -> Result<Clipboard, ClipboardError> {
    copy_to_clipboard(request, ClipboardSource::Mix(mixer), progress)
}

fn copy_to_clipboard(
    request: &CopyRequest,
    source: ClipboardSource<'_>,
    progress: Option<&dyn Fn(&TransferProgress)>,
) -> Result<Clipboard, ClipboardError> {
    let (start, end, channels) = clipboard_layout(request, source)?;
    let target = request.output_dir.join(CLIPBOARD_FILENAME);
    clear_clipboard_at(&request.output_dir)?;
    let options = staging_options(request, source, start, end);
    let plan = plan_copy(&request.image, &options)?;
    if plan.len() != 1 {
        return Err(ClipboardError::UnexpectedFileCount(plan.len()));
    }
    let staged = plan[0].path.clone();
    let result = copy_to_pc_with_progress(&request.image, &options, true, progress, None);
    if let Err(error) = result {
        let _ = std::fs::remove_file(&staged);
        return Err(error.into());
    }
    std::fs::rename(&staged, &target)?;
    Ok(Clipboard {
        path: target,
        channels,
    })
}

fn clipboard_layout(
    request: &CopyRequest,
    source: ClipboardSource<'_>,
) -> Result<(u32, u32, u16), ClipboardError> {
    let selected = request.tracks.iter().filter(|&&value| value).count();
    if selected == 0 {
        return Err(ClipboardError::NoSelectedTracks);
    }
    let (start, end) = validated_range(
        request.start_wample,
        request.end_wample,
        request.song_wamples,
    )
    .map_err(map_range_error)?;
    let (channels, bytes_per_sample) = match source {
        ClipboardSource::Tracks => (
            u16::try_from(selected).unwrap_or(u16::MAX),
            BYTES_PER_SAMPLE,
        ),
        ClipboardSource::Mix(_) => (2, MIX_BYTES_PER_SAMPLE),
    };
    let multiplier = sample_multiplier(request.sample_rate);
    let estimated = estimated_bytes(end - start, multiplier, channels, bytes_per_sample);
    if exceeds_size_limit(estimated) {
        return Err(ClipboardError::TooLong);
    }
    Ok((start, end, channels))
}

fn map_range_error(error: ReverseError) -> ClipboardError {
    match error {
        ReverseError::InvalidRange(reason) => ClipboardError::InvalidRange(reason),
        other => ClipboardError::Message(other.to_string()),
    }
}

fn staging_options(
    request: &CopyRequest,
    source: ClipboardSource<'_>,
    start: u32,
    end: u32,
) -> CopyOptions {
    let mut options = CopyOptions {
        project: request.project,
        song: Some(request.song),
        tracks: request.tracks.clone(),
        output_dir: request.output_dir.clone(),
        format: CopyFormat::Wav24,
        start_wample: Some(start),
        end_wample: Some(end),
        autosplit: false,
        filename_format: staging_stem(),
        timestamp: Some(String::new()),
        ..CopyOptions::default()
    };
    match source {
        ClipboardSource::Tracks => options.format = CopyFormat::Wav24Multi,
        ClipboardSource::Mix(mixer) => {
            options.mix_left = true;
            options.mixer = Some(mute_unselected_tracks(mixer, &request.tracks));
        }
    }
    options
}

fn mute_unselected_tracks(mixer: &MixerState, tracks: &[bool]) -> MixerState {
    let mut muted = mixer.clone();
    for (index, channel) in muted.channels.iter_mut().enumerate() {
        channel.mute = !tracks.get(index).copied().unwrap_or(false);
    }
    muted
}

fn staging_stem() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("clipboard_staging_{}_{nanos}", std::process::id())
}

#[cfg(test)]
#[path = "clipboard/tests.rs"]
mod tests;
