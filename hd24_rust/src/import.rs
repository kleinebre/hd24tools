use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::audio::{AudioError, SongAudio, TransferMonitor};
use crate::error::SectorError;
use crate::format::{
    AUDIO_BLOCK_SECTORS, FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image, geometry_for,
};
use crate::fst::{SongEntry, WordSwapSource};
use crate::mutation::{WritableSong, create_song, locate_song, set_song_length_on_source};
use crate::progress::{TransferController, TransferProgress};
use crate::sector::{SECTOR_SIZE, SectorSource};
use crate::smpte::{FrameRate, LtcGenerator};
use crate::wav::{WavError, WavPcm, read_pcm_wav_file};
use crate::{MAX_TRACKS, OpenMode, open_sector_source};

const I24_MIN: i64 = -8_388_608;
const I24_MAX: i64 = 8_388_607;
const BYTES_PER_SAMPLE: u64 = 3;

#[derive(Debug)]
pub enum ImportError {
    Sector(SectorError),
    Wav(WavError),
    Audio(AudioError),
    Io(io::Error),
    ReadOnly,
    WriteProtected,
    NonEmptySong,
    TooManySources { sources: usize, tracks: u32 },
    TrackOutOfRange { track: u32, tracks: u32 },
    SourceChannelOutOfRange { channel: u16, channels: u16 },
    SampleRateMismatch { wav: u32, song: u32 },
    InvalidMetadata(&'static str),
    Cancelled,
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sector(error) => write!(f, "{error}"),
            Self::Wav(error) => write!(f, "{error}"),
            Self::Audio(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "track list I/O error: {error}"),
            Self::ReadOnly => write!(f, "import source is read only"),
            Self::WriteProtected => write!(f, "song is write protected"),
            Self::NonEmptySong => write!(f, "song already contains audio"),
            Self::TooManySources { sources, tracks } => {
                write!(f, "{sources} sources exceed the song's {tracks} tracks")
            }
            Self::TrackOutOfRange { track, tracks } => {
                write!(f, "track {track} is outside the song's {tracks} tracks")
            }
            Self::SourceChannelOutOfRange { channel, channels } => write!(
                f,
                "source channel {channel} is outside the WAV file's {channels} channels"
            ),
            Self::SampleRateMismatch { wav, song } => {
                write!(f, "WAV rate {wav} does not match song rate {song}")
            }
            Self::InvalidMetadata(reason) => write!(f, "invalid import metadata: {reason}"),
            Self::Cancelled => write!(f, "transfer cancelled"),
        }
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sector(error) => Some(error),
            Self::Wav(error) => Some(error),
            Self::Audio(error) => Some(error),
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<SectorError> for ImportError {
    fn from(value: SectorError) -> Self {
        match value {
            SectorError::ReadOnly => Self::ReadOnly,
            other => Self::Sector(other),
        }
    }
}

impl From<WavError> for ImportError {
    fn from(value: WavError) -> Self {
        Self::Wav(value)
    }
}

impl From<AudioError> for ImportError {
    fn from(value: AudioError) -> Self {
        match value {
            AudioError::Cancelled => Self::Cancelled,
            other => Self::Audio(other),
        }
    }
}

impl From<io::Error> for ImportError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportWavOptions {
    pub project_index: usize,
    pub song_index: usize,
    pub track: u32,
    pub source: PathBuf,
    pub source_channel: Option<u16>,
    pub allow_overwrite: bool,
}

/// Options for creating a drive image and importing a list of WAV tracks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportListOptions {
    /// Path of the smart drive image to create.
    pub image: PathBuf,
    /// Volume name written to the drive info block.
    pub volume_name: String,
    /// Name of the project created by the image formatter.
    pub project_name: String,
    /// Name of the song created for the imported tracks.
    pub song_name: String,
    /// Sample rate required of every source WAV file.
    pub sample_rate: u32,
    /// Number of logical tracks in the new song.
    pub logical_tracks: u32,
    /// Number of song copies the virtual drive should have room for.
    pub copies: u32,
    /// WAV files to import, one per logical track in list order.
    pub sources: Vec<PathBuf>,
    /// Optional one-based source channel to use instead of a stereo mixdown.
    pub source_channel: Option<u16>,
    /// Replace an existing image at `image`.
    pub overwrite: bool,
}

/// Result of a completed track-list import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportListReport {
    /// Virtual sector count of the created smart image.
    pub total_sectors: u32,
    /// Audio blocks used by one copy of the imported song.
    pub audio_blocks: u32,
    /// Longest imported song length in wamples.
    pub max_wamples: u32,
    /// Number of WAV files imported.
    pub imported_tracks: usize,
    /// Final song length in wamples.
    pub song_length: u32,
    /// Virtual byte size of the created smart image.
    pub virtual_bytes: u64,
}

/// Read one WAV path per non-empty, non-comment line of `path`.
pub fn read_track_list(path: impl AsRef<Path>) -> Result<Vec<PathBuf>, ImportError> {
    let text = fs::read_to_string(path)?;
    let sources = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(PathBuf::from)
        .collect();
    Ok(sources)
}

/// Estimate the virtual sector count needed for one song.
///
/// `wamples` is the song length in 48-track wamples; at 88.2 kHz and 96 kHz
/// one wample spans two source frames. The result includes metadata overhead
/// and room for `copies` copies of the song's audio blocks.
pub fn estimate_sectors(
    wamples: u32,
    logical_tracks: u32,
    sample_rate: u32,
    copies: u32,
) -> Result<u32, ImportError> {
    if wamples == 0 {
        return Err(ImportError::InvalidMetadata("song length is zero"));
    }
    validate_track_count(logical_tracks)?;
    if sample_rate == 0 {
        return Err(ImportError::InvalidMetadata("sample rate is zero"));
    }
    if copies == 0 {
        return Err(ImportError::InvalidMetadata("copy count is zero"));
    }
    let blocks = required_audio_blocks(wamples, logical_tracks, sample_rate)?;
    let audio_sectors = overflow(|| u64::from(blocks).checked_mul(u64::from(AUDIO_BLOCK_SECTORS)))?;
    let overhead = u64::from(MIN_TOTAL_SECTORS - 1 - AUDIO_BLOCK_SECTORS);
    let all_copies = overflow(|| audio_sectors.checked_mul(u64::from(copies)))?;
    let total = overflow(|| overhead.checked_add(all_copies)?.checked_add(1))?;
    u32::try_from(total)
        .map_err(|_| ImportError::InvalidMetadata("virtual drive size exceeds 2 TiB"))
}

/// Create a smart image, song, and tracks from a list of WAV files.
pub fn import_track_list(options: &ImportListOptions) -> Result<ImportListReport, ImportError> {
    import_track_list_with_progress(options, None, None)
}

/// Create a smart image and import a track list with progress and cancellation.
pub fn import_track_list_with_progress(
    options: &ImportListOptions,
    progress: Option<&dyn Fn(&TransferProgress)>,
    controller: Option<&TransferController>,
) -> Result<ImportListReport, ImportError> {
    validate_import_list_options(options)?;
    let max_wamples = validate_sources(options)?;
    if let Some(controller) = controller
        && controller.is_cancelled()
    {
        return Err(ImportError::Cancelled);
    }
    let mut monitor = TransferMonitor::new(
        0,
        estimated_import_bytes(options, max_wamples),
        progress,
        controller,
    );
    monitor.report();
    let total_sectors = estimate_sectors(
        max_wamples,
        options.logical_tracks,
        options.sample_rate,
        options.copies,
    )?;
    geometry_for(total_sectors)?;
    let params = FormatParams {
        total_sectors,
        volume_name: options.volume_name.clone(),
        project_name: options.project_name.clone(),
    };
    create_smart_hd24_image(&options.image, &params, options.overwrite)?;
    let song_index = create_song(
        &options.image,
        1,
        &options.song_name,
        options.sample_rate,
        options.logical_tracks,
    )?;
    let source = open_sector_source(&options.image, OpenMode::ReadWrite)?;
    let mut fst = WordSwapSource::new(source);
    let per_track = estimated_import_bytes(options, max_wamples)
        / u64::try_from(options.sources.len()).unwrap_or(u64::MAX);
    for (index, path) in options.sources.iter().enumerate() {
        monitor.check()?;
        let track = u32::try_from(index)
            .map_err(|_| ImportError::InvalidMetadata("track index overflows"))?;
        let import_options = ImportWavOptions {
            project_index: 1,
            song_index,
            track,
            source: path.clone(),
            source_channel: options.source_channel,
            allow_overwrite: true,
        };
        import_wav_to_track_on_source(&mut fst, &import_options)?;
        monitor.advance(per_track)?;
    }
    monitor.finish();
    let located = locate_song(&mut fst, 1, song_index)?;
    let audio_blocks =
        required_audio_blocks(max_wamples, options.logical_tracks, options.sample_rate)?;
    let virtual_bytes = u64::from(total_sectors) * SECTOR_SIZE as u64;
    Ok(ImportListReport {
        total_sectors,
        audio_blocks,
        max_wamples,
        imported_tracks: options.sources.len(),
        song_length: located.song.wamples,
        virtual_bytes,
    })
}

fn estimated_import_bytes(options: &ImportListOptions, max_wamples: u32) -> u64 {
    let chanmult = if options.sample_rate >= 88_200 { 2 } else { 1 };
    u64::from(max_wamples)
        .saturating_mul(u64::from(options.logical_tracks))
        .saturating_mul(chanmult)
        .saturating_mul(BYTES_PER_SAMPLE)
}

pub fn import_wav_to_track(
    path: impl AsRef<Path>,
    options: ImportWavOptions,
) -> Result<u32, ImportError> {
    let source = open_sector_source(path, OpenMode::ReadWrite)?;
    let mut fst = WordSwapSource::new(source);
    import_wav_to_track_on_source(&mut fst, &options)
}

pub fn import_wav_to_track_on_source<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    options: &ImportWavOptions,
) -> Result<u32, ImportError> {
    if !source.is_writable() {
        return Err(ImportError::ReadOnly);
    }
    let wav = read_pcm_wav_file(&options.source)?;
    let song = locate_song(source, options.project_index, options.song_index)?;
    let chanmult = validate_import(&song.song, &wav, options)?;
    let mono = mono_samples(&wav, options.source_channel)?;
    let (samples, required) = pad_to_wamples(mono, chanmult)?;
    write_samples(source, options, &samples, required)
}

pub fn erase_track(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    track: u32,
) -> Result<(), ImportError> {
    let source = open_sector_source(path, OpenMode::ReadWrite)?;
    let mut fst = WordSwapSource::new(source);
    erase_track_on_source(&mut fst, project_index, song_index, track)
}

pub fn erase_track_on_source<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    project_index: usize,
    song_index: usize,
    track: u32,
) -> Result<(), ImportError> {
    let song = locate_song(source, project_index, song_index)?;
    clear_track_on_source(
        source,
        project_index,
        song_index,
        track,
        0,
        song.song.wamples,
    )
}

pub fn silence_track_wamples(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    track: u32,
    start_wample: u32,
    count: u32,
) -> Result<(), ImportError> {
    let source = open_sector_source(path, OpenMode::ReadWrite)?;
    let mut fst = WordSwapSource::new(source);
    silence_track_wamples_on_source(
        &mut fst,
        project_index,
        song_index,
        track,
        start_wample,
        count,
    )
}

pub fn silence_track_wamples_on_source<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    project_index: usize,
    song_index: usize,
    track: u32,
    start_wample: u32,
    count: u32,
) -> Result<(), ImportError> {
    clear_track_on_source(
        source,
        project_index,
        song_index,
        track,
        start_wample,
        count,
    )
}

/// Stripe a full song-length SMPTE/LTC signal onto one logical track.
pub fn stripe_smpte_track(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    track: u32,
) -> Result<(), ImportError> {
    let source = open_sector_source(path, OpenMode::ReadWrite)?;
    let mut fst = WordSwapSource::new(source);
    stripe_smpte_track_on_source(&mut fst, project_index, song_index, track)
}

/// Stripe SMPTE/LTC onto a track using an already-opened writable source.
pub fn stripe_smpte_track_on_source<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    project_index: usize,
    song_index: usize,
    track: u32,
) -> Result<(), ImportError> {
    if !source.is_writable() {
        return Err(ImportError::ReadOnly);
    }
    let located = locate_song(source, project_index, song_index)?;
    if located.song.is_write_protected() {
        return Err(ImportError::WriteProtected);
    }
    let tracks = located.song.logical_channels();
    if track >= tracks {
        return Err(ImportError::TrackOutOfRange { track, tracks });
    }
    if located.song.wamples == 0 {
        return Err(ImportError::InvalidMetadata("song has no audio length"));
    }
    let physical = u32::from(located.song.physical_channels);
    let chanmult = physical / tracks;
    if !matches!(chanmult, 1 | 2) {
        return Err(ImportError::InvalidMetadata(
            "song channel multiplier must be one or two",
        ));
    }
    let count = u64::from(located.song.wamples) * u64::from(chanmult);
    let count = usize::try_from(count)
        .map_err(|_| ImportError::InvalidMetadata("SMPTE stripe length overflows"))?;
    let generator = LtcGenerator::new(located.song.sample_rate, FrameRate::Fps30)
        .map_err(|_| ImportError::InvalidMetadata("song has an invalid sample rate"))?;
    let samples: Vec<i32> = generator.take(count).collect();
    let audio = SongAudio::new(
        located.superblock,
        located.song.clone(),
        located.allocation.clone(),
    )?;
    audio.write_track_wamples(source.inner_mut(), track, 0, &samples)?;
    Ok(())
}

fn clear_track_on_source<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    project_index: usize,
    song_index: usize,
    track: u32,
    start_wample: u32,
    count: u32,
) -> Result<(), ImportError> {
    if !source.is_writable() {
        return Err(ImportError::ReadOnly);
    }
    let located = locate_song(source, project_index, song_index)?;
    if located.song.is_write_protected() {
        return Err(ImportError::WriteProtected);
    }
    let tracks = located.song.logical_channels();
    if track >= tracks {
        return Err(ImportError::TrackOutOfRange { track, tracks });
    }
    let audio = SongAudio::new(
        located.superblock,
        located.song.clone(),
        located.allocation.clone(),
    )?;
    audio.silence_track_wamples(source.inner_mut(), track, start_wample, count)?;
    Ok(())
}

fn validate_import(
    song: &SongEntry,
    wav: &WavPcm,
    options: &ImportWavOptions,
) -> Result<u32, ImportError> {
    let tracks = song.logical_channels();
    if tracks == 0 {
        return Err(ImportError::InvalidMetadata("song has no logical tracks"));
    }
    if options.track >= tracks {
        return Err(ImportError::TrackOutOfRange {
            track: options.track,
            tracks,
        });
    }
    if song.is_write_protected() {
        return Err(ImportError::WriteProtected);
    }
    if song.wamples > 0 && !options.allow_overwrite {
        return Err(ImportError::NonEmptySong);
    }
    if wav.sample_rate != song.sample_rate {
        return Err(ImportError::SampleRateMismatch {
            wav: wav.sample_rate,
            song: song.sample_rate,
        });
    }
    let physical = u32::from(song.physical_channels);
    let chanmult = physical / tracks;
    if !matches!(chanmult, 1 | 2) {
        return Err(ImportError::InvalidMetadata(
            "song channel multiplier must be one or two",
        ));
    }
    Ok(chanmult)
}

fn mono_samples(wav: &WavPcm, channel: Option<u16>) -> Result<Vec<i32>, ImportError> {
    let channels = usize::from(wav.channels);
    if channels == 0 {
        return Err(ImportError::InvalidMetadata("WAV file has no channels"));
    }
    if let Some(channel) = channel {
        return select_channel(wav, channels, channel);
    }
    if !wav.samples.len().is_multiple_of(channels) {
        return Err(ImportError::InvalidMetadata("WAV frames are incomplete"));
    }
    Ok(wav.samples.chunks_exact(channels).map(mix_frame).collect())
}

fn select_channel(wav: &WavPcm, channels: usize, channel: u16) -> Result<Vec<i32>, ImportError> {
    let index = usize::from(channel);
    if index == 0 || index > channels {
        return Err(ImportError::SourceChannelOutOfRange {
            channel,
            channels: wav.channels,
        });
    }
    Ok(wav
        .samples
        .iter()
        .skip(index - 1)
        .step_by(channels)
        .copied()
        .collect())
}

fn mix_frame(frame: &[i32]) -> i32 {
    let total: i64 = frame.iter().map(|sample| i64::from(*sample)).sum();
    let average = total / frame.len() as i64;
    average.clamp(I24_MIN, I24_MAX) as i32
}

fn pad_to_wamples(samples: Vec<i32>, chanmult: u32) -> Result<(Vec<i32>, u32), ImportError> {
    if samples.is_empty() {
        return Err(ImportError::InvalidMetadata("WAV file contains no audio"));
    }
    let width = chanmult as usize;
    let wamples = samples.len().div_ceil(width);
    let required = u32::try_from(wamples)
        .map_err(|_| ImportError::InvalidMetadata("imported song length overflows"))?;
    let mut padded = samples;
    padded.resize(wamples * width, 0);
    Ok((padded, required))
}

fn write_samples<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    options: &ImportWavOptions,
    samples: &[i32],
    required: u32,
) -> Result<u32, ImportError> {
    let actual = set_song_length_on_source(
        source,
        options.project_index,
        options.song_index,
        required,
        true,
    )?;
    let updated: WritableSong = locate_song(source, options.project_index, options.song_index)?;
    let audio = SongAudio::new(
        updated.superblock,
        updated.song.clone(),
        updated.allocation.clone(),
    )?;
    audio.write_track_wamples(source.inner_mut(), options.track, 0, samples)?;
    Ok(actual)
}

fn validate_track_count(tracks: u32) -> Result<(), ImportError> {
    if tracks == 0 || u64::from(tracks) > MAX_TRACKS as u64 {
        return Err(ImportError::InvalidMetadata(
            "logical track count is out of range",
        ));
    }
    Ok(())
}

fn validate_import_list_options(options: &ImportListOptions) -> Result<(), ImportError> {
    if options.volume_name.trim().is_empty() {
        return Err(ImportError::InvalidMetadata("volume name is empty"));
    }
    if options.project_name.trim().is_empty() {
        return Err(ImportError::InvalidMetadata("project name is empty"));
    }
    if options.song_name.trim().is_empty() {
        return Err(ImportError::InvalidMetadata("song name is empty"));
    }
    validate_track_count(options.logical_tracks)?;
    if options.sources.is_empty() {
        return Err(ImportError::InvalidMetadata("track list is empty"));
    }
    if options.sources.len() > options.logical_tracks as usize {
        return Err(ImportError::TooManySources {
            sources: options.sources.len(),
            tracks: options.logical_tracks,
        });
    }
    if options.sample_rate == 0 {
        return Err(ImportError::InvalidMetadata("sample rate is zero"));
    }
    if options.copies == 0 {
        return Err(ImportError::InvalidMetadata("copy count is zero"));
    }
    Ok(())
}

fn validate_sources(options: &ImportListOptions) -> Result<u32, ImportError> {
    let mut max_wamples = 0;
    for source in &options.sources {
        let wav = read_pcm_wav_file(source)?;
        if wav.sample_rate != options.sample_rate {
            return Err(ImportError::SampleRateMismatch {
                wav: wav.sample_rate,
                song: options.sample_rate,
            });
        }
        let frames = u32::try_from(wav.frames())
            .map_err(|_| ImportError::InvalidMetadata("WAV frame count overflows"))?;
        if frames == 0 {
            return Err(ImportError::InvalidMetadata(
                "track list contains an empty WAV file",
            ));
        }
        let wamples = wamples_for_rate(frames, options.sample_rate)?;
        max_wamples = max_wamples.max(wamples);
    }
    Ok(max_wamples)
}

fn wamples_for_rate(frames: u32, sample_rate: u32) -> Result<u32, ImportError> {
    let width = if sample_rate >= 88_200 { 2 } else { 1 };
    Ok(frames.div_ceil(width))
}

fn samples_per_wample_block(tracks: u32, sample_rate: u32) -> Result<u64, ImportError> {
    let chanmult = if sample_rate >= 88_200 { 2 } else { 1 };
    let physical = u64::from(tracks) * chanmult;
    let samples = u64::from(AUDIO_BLOCK_SECTORS) * SECTOR_SIZE as u64 / BYTES_PER_SAMPLE / physical;
    if samples == 0 {
        return Err(ImportError::InvalidMetadata(
            "track count exceeds audio block capacity",
        ));
    }
    Ok(samples)
}

fn required_audio_blocks(wamples: u32, tracks: u32, sample_rate: u32) -> Result<u32, ImportError> {
    let per_block = samples_per_wample_block(tracks, sample_rate)?;
    let blocks = u64::from(wamples).div_ceil(per_block);
    u32::try_from(blocks).map_err(|_| ImportError::InvalidMetadata("audio block count overflows"))
}

fn overflow<T>(compute: impl FnOnce() -> Option<T>) -> Result<T, ImportError> {
    compute().ok_or(ImportError::InvalidMetadata("sector count overflows"))
}

#[cfg(test)]
#[path = "import/tests.rs"]
mod tests;
