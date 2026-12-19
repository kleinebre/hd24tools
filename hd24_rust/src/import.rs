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
use crate::pcm_input::{
    InputError, PREFERRED_BITS_PER_SAMPLE, PcmInput, SampleFormat, read_pcm_input_file,
};
use crate::progress::{TransferController, TransferProgress};
use crate::sector::{SECTOR_SIZE, SectorSource};
use crate::smpte::{FrameRate, LtcGenerator, Timecode};
use crate::{MAX_TRACKS, OpenMode, open_sector_source};

const I24_MIN: i64 = -8_388_608;
const I24_MAX: i64 = 8_388_607;
const BYTES_PER_SAMPLE: u64 = 3;

#[derive(Debug)]
pub enum ImportError {
    Sector(SectorError),
    Input(InputError),
    Audio(AudioError),
    Io(io::Error),
    ReadOnly,
    WriteProtected,
    NonEmptySong,
    TooManySources { sources: usize, tracks: u32 },
    TrackOutOfRange { track: u32, tracks: u32 },
    SourceChannelOutOfRange { channel: u16, channels: u16 },
    InvalidMetadata(&'static str),
    Cancelled,
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sector(error) => write!(f, "{error}"),
            Self::Input(error) => write!(f, "{error}"),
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
                "source channel {channel} is outside the input file's {channels} channels"
            ),
            Self::InvalidMetadata(reason) => write!(f, "invalid import metadata: {reason}"),
            Self::Cancelled => write!(f, "transfer cancelled"),
        }
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sector(error) => Some(error),
            Self::Input(error) => Some(error),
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

impl From<InputError> for ImportError {
    fn from(value: InputError) -> Self {
        Self::Input(value)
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

/// A non-fatal diagnostic raised before source samples are written.
///
/// A warning handler returns `true` to continue (the OK button) or `false` to
/// cancel the transfer. `dialog_text` presents the finding, its cause and the
/// consequence of continuing so a GUI can offer a genuine OK/Cancel choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportWarning {
    /// Short heading for the dialog.
    pub title: &'static str,
    /// What was found in the source file.
    pub message: String,
    /// Why the finding needs the user's attention.
    pub cause: String,
    /// What will happen when the user presses OK.
    pub consequence: String,
    /// Source file that produced the warning.
    pub source: PathBuf,
}

impl ImportWarning {
    /// Text for an OK/Cancel dialog explaining cause and outcome.
    pub fn dialog_text(&self) -> String {
        format!(
            "{}\n\n{}\n\nCause: {}\n\nPress OK: {}",
            self.title, self.message, self.cause, self.consequence
        )
    }
}

/// Options for importing one WAV or AIFF file into a single track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportWavOptions {
    /// One-based project index in the target image.
    pub project_index: usize,
    /// Zero-based song index within the project.
    pub song_index: usize,
    /// Zero-based logical track to write.
    pub track: u32,
    /// WAV or AIFF source file.
    pub source: PathBuf,
    /// Optional one-based source channel instead of a mixdown.
    pub source_channel: Option<u16>,
    /// Replace audio samples already present in the target track.
    pub allow_overwrite: bool,
}

/// Options for creating a drive image and importing a list of audio tracks.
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
    /// Sample rate of the new song; differing sources warn and are not resampled.
    pub sample_rate: u32,
    /// Number of logical tracks in the new song.
    pub logical_tracks: u32,
    /// Number of song copies the virtual drive should have room for.
    pub copies: u32,
    /// WAV or AIFF files to import, one per logical track in list order.
    pub sources: Vec<PathBuf>,
    /// Optional one-based source channel to use instead of a stereo mixdown.
    pub source_channel: Option<u16>,
    /// Replace an existing image at `image`.
    pub overwrite: bool,
}

/// Result of a completed track-list import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportListReport {
    /// Virtual sector count of the created smart image.
    pub total_sectors: u32,
    /// Audio blocks used by one copy of the imported song.
    pub audio_blocks: u32,
    /// Longest imported song length in wamples.
    pub max_wamples: u32,
    /// Number of audio files imported.
    pub imported_tracks: usize,
    /// Non-fatal warnings collected from the source files.
    pub warnings: Vec<ImportWarning>,
    /// Final song length in wamples.
    pub song_length: u32,
    /// Virtual byte size of the created smart image.
    pub virtual_bytes: u64,
}

/// Read one audio path per non-empty, non-comment line of `path`.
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

/// Create a smart image, song, and tracks from a list of WAV or AIFF files.
pub fn import_track_list(options: &ImportListOptions) -> Result<ImportListReport, ImportError> {
    import_track_list_with_progress_and_warnings(options, None, None, None)
}

/// Create a smart image and import a track list with progress and cancellation.
pub fn import_track_list_with_progress(
    options: &ImportListOptions,
    progress: Option<&dyn Fn(&TransferProgress)>,
    controller: Option<&TransferController>,
) -> Result<ImportListReport, ImportError> {
    import_track_list_with_progress_and_warnings(options, progress, controller, None)
}

/// Import a track list, offering each non-fatal source warning to the caller.
///
/// The handler returns `true` for OK (continue) and `false` for Cancel (stop).
pub fn import_track_list_with_warnings(
    options: &ImportListOptions,
    warning: Option<&dyn Fn(&ImportWarning) -> bool>,
) -> Result<ImportListReport, ImportError> {
    import_track_list_with_progress_and_warnings(options, None, None, warning)
}

/// Import a track list with progress, cancellation and source warnings.
pub fn import_track_list_with_progress_and_warnings(
    options: &ImportListOptions,
    progress: Option<&dyn Fn(&TransferProgress)>,
    controller: Option<&TransferController>,
    warning: Option<&dyn Fn(&ImportWarning) -> bool>,
) -> Result<ImportListReport, ImportError> {
    validate_import_list_options(options)?;
    let mut warnings = Vec::new();
    let max_wamples = validate_sources(options, warning, &mut warnings)?;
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
        warnings,
    })
}

fn estimated_import_bytes(options: &ImportListOptions, max_wamples: u32) -> u64 {
    let chanmult = if options.sample_rate >= 88_200 { 2 } else { 1 };
    u64::from(max_wamples)
        .saturating_mul(u64::from(options.logical_tracks))
        .saturating_mul(chanmult)
        .saturating_mul(BYTES_PER_SAMPLE)
}

/// Import one WAV or AIFF file into a single track.
///
/// A source shorter than the existing song leaves the song length unchanged;
/// a longer source lengthens the song with silenced clusters.
pub fn import_wav_to_track(
    path: impl AsRef<Path>,
    options: ImportWavOptions,
) -> Result<u32, ImportError> {
    import_wav_to_track_with_warnings(path, options, None)
}

/// Import one audio file, offering each non-fatal warning to the caller.
pub fn import_wav_to_track_with_warnings(
    path: impl AsRef<Path>,
    options: ImportWavOptions,
    warning: Option<&dyn Fn(&ImportWarning) -> bool>,
) -> Result<u32, ImportError> {
    let source = open_sector_source(path, OpenMode::ReadWrite)?;
    let mut fst = WordSwapSource::new(source);
    import_wav_to_track_on_source_with_warnings(&mut fst, &options, warning)
}

/// Import one audio file through an already-open writable source.
pub fn import_wav_to_track_on_source<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    options: &ImportWavOptions,
) -> Result<u32, ImportError> {
    import_wav_to_track_on_source_with_warnings(source, options, None)
}

/// Import one audio file through an open source with source warnings.
pub fn import_wav_to_track_on_source_with_warnings<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    options: &ImportWavOptions,
    warning: Option<&dyn Fn(&ImportWarning) -> bool>,
) -> Result<u32, ImportError> {
    if !source.is_writable() {
        return Err(ImportError::ReadOnly);
    }
    let input = read_pcm_input_file(&options.source)?;
    import_pcm_input_on_source(source, options, input, warning)
}

fn import_pcm_input_on_source<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    options: &ImportWavOptions,
    input: PcmInput,
    warning: Option<&dyn Fn(&ImportWarning) -> bool>,
) -> Result<u32, ImportError> {
    if !source.is_writable() {
        return Err(ImportError::ReadOnly);
    }
    let song = locate_song(source, options.project_index, options.song_index)?;
    let chanmult = validate_import(&song.song, &input, options)?;
    let mut warnings = Vec::new();
    warn_about_source(
        warning,
        &mut warnings,
        &options.source,
        &input,
        song.song.sample_rate,
        &song.song.name(),
        options.source_channel,
    )?;
    let mono = mono_samples(input, options.source_channel)?;
    let (samples, required) = pad_to_wamples(mono, chanmult)?;
    write_samples(source, options, &samples, required, song.song.wamples)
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
    stripe_smpte_track_with_timecode(path, project_index, song_index, track, Timecode::default())
}

/// Stripe a full song-length SMPTE/LTC signal from a chosen start time.
pub fn stripe_smpte_track_with_timecode(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    track: u32,
    start: Timecode,
) -> Result<(), ImportError> {
    let source = open_sector_source(path, OpenMode::ReadWrite)?;
    let mut fst = WordSwapSource::new(source);
    stripe_smpte_track_with_timecode_on_source(&mut fst, project_index, song_index, track, start)
}

/// Stripe SMPTE/LTC onto a track using an already-opened writable source.
pub fn stripe_smpte_track_on_source<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    project_index: usize,
    song_index: usize,
    track: u32,
) -> Result<(), ImportError> {
    stripe_smpte_track_with_timecode_on_source(
        source,
        project_index,
        song_index,
        track,
        Timecode::default(),
    )
}

/// Stripe offset SMPTE/LTC using an already-opened writable source.
pub fn stripe_smpte_track_with_timecode_on_source<S: SectorSource>(
    source: &mut WordSwapSource<S>,
    project_index: usize,
    song_index: usize,
    track: u32,
    start: Timecode,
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
    if located.song.sample_rate == 0 {
        return Err(ImportError::InvalidMetadata(
            "song has an invalid sample rate",
        ));
    }
    let mut generator =
        LtcGenerator::with_start_timecode(located.song.sample_rate, FrameRate::Fps30, start)
            .map_err(|_| ImportError::InvalidMetadata("invalid SMPTE stripe start time"))?;
    let audio = SongAudio::new(
        located.superblock,
        located.song.clone(),
        located.allocation.clone(),
    )?;
    let mut samples = Vec::new();
    let mut done = 0;
    while done < located.song.wamples {
        let take = (located.song.wamples - done).min(audio.wamples_per_block());
        let sample_count = usize::try_from(take)
            .ok()
            .and_then(|value| value.checked_mul(chanmult as usize))
            .ok_or(ImportError::InvalidMetadata(
                "SMPTE stripe length overflows",
            ))?;
        samples.clear();
        samples.extend(generator.by_ref().take(sample_count));
        if samples.len() != sample_count {
            return Err(ImportError::InvalidMetadata("SMPTE generator ended early"));
        }
        audio.write_track_wamples(source.inner_mut(), track, done, &samples)?;
        done += take;
    }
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
    input: &PcmInput,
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
    if input.channels == 0 {
        return Err(ImportError::InvalidMetadata("input file has no channels"));
    }
    if song.is_write_protected() {
        return Err(ImportError::WriteProtected);
    }
    if song.wamples > 0 && !options.allow_overwrite {
        return Err(ImportError::NonEmptySong);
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

fn mono_samples(input: PcmInput, channel: Option<u16>) -> Result<Vec<i32>, ImportError> {
    let channels = usize::from(input.channels);
    if let Some(channel) = channel {
        return select_channel(&input, channels, channel);
    }
    if channels == 0 {
        return Err(ImportError::InvalidMetadata("input has no channels"));
    }
    if !input.samples.len().is_multiple_of(channels) {
        return Err(ImportError::InvalidMetadata("input frames are incomplete"));
    }
    if channels == 1 {
        return Ok(input.samples);
    }
    Ok(input
        .samples
        .chunks_exact(channels)
        .map(mix_frame)
        .collect())
}

fn select_channel(
    input: &PcmInput,
    channels: usize,
    channel: u16,
) -> Result<Vec<i32>, ImportError> {
    let index = usize::from(channel);
    if index == 0 || index > channels {
        return Err(ImportError::SourceChannelOutOfRange {
            channel,
            channels: input.channels,
        });
    }
    Ok(input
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
        return Err(ImportError::InvalidMetadata("input file contains no audio"));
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
    current_wamples: u32,
) -> Result<u32, ImportError> {
    let actual = if required > current_wamples {
        set_song_length_on_source(
            source,
            options.project_index,
            options.song_index,
            required,
            true,
        )?
    } else {
        current_wamples
    };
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

fn validate_sources(
    options: &ImportListOptions,
    warning: Option<&dyn Fn(&ImportWarning) -> bool>,
    warnings: &mut Vec<ImportWarning>,
) -> Result<u32, ImportError> {
    let mut max_wamples = 0;
    for source in &options.sources {
        let input = read_pcm_input_file(source)?;
        warn_about_source(
            warning,
            warnings,
            source,
            &input,
            options.sample_rate,
            &options.song_name,
            options.source_channel,
        )?;
        let frames = u32::try_from(input.frames())
            .map_err(|_| ImportError::InvalidMetadata("input frame count overflows"))?;
        if frames == 0 {
            return Err(ImportError::InvalidMetadata(
                "track list contains an empty audio file",
            ));
        }
        let wamples = wamples_for_rate(frames, options.sample_rate)?;
        max_wamples = max_wamples.max(wamples);
    }
    Ok(max_wamples)
}

fn warn_about_source(
    handler: Option<&dyn Fn(&ImportWarning) -> bool>,
    collected: &mut Vec<ImportWarning>,
    source: &Path,
    input: &PcmInput,
    song_rate: u32,
    song_name: &str,
    source_channel: Option<u16>,
) -> Result<(), ImportError> {
    if input.sample_rate != song_rate {
        let warning = ImportWarning {
            title: "Source sample rate differs",
            message: format!(
                "{} is {} Hz, but song \"{}\" is {} Hz.",
                source.display(),
                input.sample_rate,
                song_name,
                song_rate
            ),
            cause: "The source file was recorded at a different sample rate than the target song."
                .to_owned(),
            consequence: "No resampling is performed. OK copies each source sample unchanged at \
                          the song rate, so the audio plays at a different speed and pitch; \
                          Cancel stops this transfer."
                .to_owned(),
            source: source.to_path_buf(),
        };
        emit_warning(handler, collected, warning)?;
    }
    if input.bits_per_sample != PREFERRED_BITS_PER_SAMPLE {
        let conversion = match input.format {
            SampleFormat::Pcm => {
                "OK converts samples to signed 24-bit: 16-bit shifts up 8 bits, 32-bit drops \
                 the low 8 bits."
            }
            SampleFormat::Float => {
                "OK scales floating-point samples to signed 24-bit and clamps them to range."
            }
        };
        let warning = ImportWarning {
            title: "Source bit depth differs",
            message: format!(
                "{} uses {}-bit {} samples; HD24 audio is 24-bit.",
                source.display(),
                input.bits_per_sample,
                input.format
            ),
            cause: "The preferred source is 24-bit audio at the song's sample rate.".to_owned(),
            consequence: format!("{conversion} Cancel stops this transfer."),
            source: source.to_path_buf(),
        };
        emit_warning(handler, collected, warning)?;
    }
    if source_channel.is_none() && input.channels > 1 {
        let warning = ImportWarning {
            title: "Source has multiple channels",
            message: format!(
                "{} has {} channels; one HD24 track holds one channel.",
                source.display(),
                input.channels
            ),
            cause: "Multi-channel sources must be reduced to one signal for a single track."
                .to_owned(),
            consequence: "OK averages the source channels into mono; Cancel stops this transfer."
                .to_owned(),
            source: source.to_path_buf(),
        };
        emit_warning(handler, collected, warning)?;
    }
    Ok(())
}

fn emit_warning(
    handler: Option<&dyn Fn(&ImportWarning) -> bool>,
    collected: &mut Vec<ImportWarning>,
    warning: ImportWarning,
) -> Result<(), ImportError> {
    let proceed = match handler {
        Some(handler) => handler(&warning),
        None => true,
    };
    collected.push(warning);
    if proceed {
        return Ok(());
    }
    Err(ImportError::Cancelled)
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
