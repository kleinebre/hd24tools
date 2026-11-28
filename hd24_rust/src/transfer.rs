//! High-level "Copy to PC" transfer support.
//!
//! The `hd24connect` GUI uses this module to export one or more songs from an
//! HD24 drive to mono WAV files. It keeps filename generation, track selection
//! and overwrite planning separate from the FLTK widgets so that another
//! frontend can reuse the same behaviour.

use std::collections::BTreeSet;
use std::fmt;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::audio::{AudioError, AudioRange, SongAudio, TransferMonitor};
use crate::audio_writer::AudioContainer;
use crate::error::SectorError;
use crate::fst::{DriveInfo, ProjectInfo, SongEntry, Superblock, WordSwapSource};
use crate::pcm::sample_bytes;
use crate::progress::{TransferController, TransferProgress};
use crate::sector::SectorSource;
use crate::{OpenMode, open_sector_source};

/// Default filename template, matching the C++ frontend's `<pn>-<sn>-Track<t#>`.
pub const DEFAULT_FILENAME_FORMAT: &str = "<pn>-<sn>-Track<t#>";
/// Highest track number the HD24 can record.
pub const MAX_TRACKS: usize = 24;
/// Default automatic split size: 1 GiB, as used by the C++ frontend.
pub const DEFAULT_SPLIT_BYTES: u64 = 1_073_741_824;
/// Split sizes shown by the Copy to PC tab, followed by "user defined".
pub const SPLIT_SIZES: [u64; 6] = [
    650_000_000,
    700_000_000,
    1_073_741_824,
    2_147_483_648,
    4_294_967_296,
    4_700_000_000,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyFormat {
    Wav16,
    Wav24,
    Wav32,
    Wav24Stereo,
    Wav24Multi,
    Aiff24Mono,
    Aiff24Stereo,
    Aiff24Multi,
}

impl CopyFormat {
    pub const ALL: [Self; 8] = [
        Self::Wav16,
        Self::Wav24,
        Self::Wav32,
        Self::Wav24Stereo,
        Self::Wav24Multi,
        Self::Aiff24Mono,
        Self::Aiff24Stereo,
        Self::Aiff24Multi,
    ];

    pub fn bits(self) -> u16 {
        match self {
            Self::Wav16 => 16,
            Self::Wav32 => 32,
            _ => 24,
        }
    }

    /// Canonical `<container>_<bits>_<channels>` name for control output.
    pub fn name(self) -> &'static str {
        match self {
            Self::Wav16 => "wav_16_mono",
            Self::Wav24 => "wav_24_mono",
            Self::Wav32 => "wav_32_mono",
            Self::Wav24Stereo => "wav_24_stereo",
            Self::Wav24Multi => "wav_24_multi",
            Self::Aiff24Mono => "aiff_24_mono",
            Self::Aiff24Stereo => "aiff_24_stereo",
            Self::Aiff24Multi => "aiff_24_multi",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Wav16 => "WAV (16 bit), mono",
            Self::Wav24 => "WAV (24 bit), mono",
            Self::Wav32 => "WAV (32 bit), mono",
            Self::Wav24Stereo => "WAV (24 bit), stereo",
            Self::Wav24Multi => "WAV (24 bit), multi",
            Self::Aiff24Mono => "AIF (24 bit), mono",
            Self::Aiff24Stereo => "AIF (24 bit), stereo",
            Self::Aiff24Multi => "AIF (24 bit), multi",
        }
    }

    pub fn container(self) -> AudioContainer {
        match self {
            Self::Aiff24Mono | Self::Aiff24Stereo | Self::Aiff24Multi => AudioContainer::Aiff,
            _ => AudioContainer::Wav,
        }
    }

    pub fn fixed_channels(self) -> Option<u16> {
        match self {
            Self::Wav24Stereo | Self::Aiff24Stereo => Some(2),
            Self::Wav24Multi | Self::Aiff24Multi => None,
            _ => Some(1),
        }
    }

    pub fn from_name(value: &str) -> Option<Self> {
        let value = value.trim().to_ascii_lowercase();
        if let Some(format) = Self::ALL
            .iter()
            .copied()
            .find(|format| format.name() == value)
        {
            return Some(format);
        }
        let normalized = value.replace([' ', '_'], "-");
        match normalized.as_str() {
            "16" | "wav16" | "wav-16" | "wav-16-bit" => Some(Self::Wav16),
            "24" | "wav24" | "wav-24" | "wav-24-bit" => Some(Self::Wav24),
            "32" | "wav32" | "wav-32" | "wav-32-bit" => Some(Self::Wav32),
            "stereo" | "wav24-stereo" | "wav-stereo" => Some(Self::Wav24Stereo),
            "multi" | "wav24-multi" | "wav-multi" => Some(Self::Wav24Multi),
            "aif" | "aiff" | "aif24" | "aiff24" | "aif24-mono" | "aiff24-mono" => {
                Some(Self::Aiff24Mono)
            }
            "aif-stereo" | "aiff-stereo" | "aif24-stereo" | "aiff24-stereo" => {
                Some(Self::Aiff24Stereo)
            }
            "aif-multi" | "aiff-multi" | "aif24-multi" | "aiff24-multi" => Some(Self::Aiff24Multi),
            _ => None,
        }
    }
}

/// Type of output file produced by a Copy to PC plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputKind {
    /// One mono file per selected track.
    Track,
    /// One interleaved file containing several selected tracks.
    Interleaved,
    /// One 32-bit float stereo mixdown file per song.
    Mixdown,
}

/// Parameters for one Copy to PC run.
#[derive(Debug, Clone, PartialEq)]
pub struct CopyOptions {
    /// One-based project index.
    pub project: usize,
    /// One-based song index, or `None` for every song in the project.
    pub song: Option<usize>,
    /// One entry per track; index zero is track 1.
    pub tracks: Vec<bool>,
    /// Directory that receives the WAV files.
    pub output_dir: PathBuf,
    /// Output PCM format.
    pub format: CopyFormat,
    /// Optional first wample to export.
    pub start_wample: Option<u32>,
    /// Optional last wample (exclusive) to export.
    pub end_wample: Option<u32>,
    /// Optional sample rate stamped into every WAV header.
    pub sample_rate: Option<u32>,
    /// Split large exports into numbered `_partN` files.
    pub autosplit: bool,
    /// Approximate maximum data bytes per part; zero disables splitting.
    pub max_split_bytes: u64,
    /// Select the C++ "Mixer Left" master mixdown.
    pub mix_left: bool,
    /// Select the C++ "Mixer Right" master mixdown.
    pub mix_right: bool,
    /// Filename template; see [`render_filename`].
    pub filename_format: String,
    /// Value substituted for `<time>`; a C++-style timestamp is generated if absent.
    pub timestamp: Option<String>,
    /// Value added to `<t#+off>` track numbers.
    pub reel_offset: u32,
    /// Optional mixer state applied to mixdown exports.
    pub mixer: Option<crate::MixerState>,
}

impl Default for CopyOptions {
    fn default() -> Self {
        Self {
            project: 1,
            song: None,
            tracks: vec![true; MAX_TRACKS],
            output_dir: PathBuf::from("."),
            format: CopyFormat::Wav24,
            start_wample: None,
            end_wample: None,
            sample_rate: None,
            autosplit: true,
            max_split_bytes: DEFAULT_SPLIT_BYTES,
            mix_left: false,
            mix_right: false,
            filename_format: DEFAULT_FILENAME_FORMAT.to_owned(),
            timestamp: None,
            reel_offset: 0,
            mixer: None,
        }
    }
}

impl CopyOptions {
    /// Whether this run exports a stereo mixdown instead of separate tracks.
    pub fn is_mixdown(&self) -> bool {
        self.mix_left || self.mix_right
    }
}

/// One WAV file that will be created by a transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    /// Zero-based song index within the selected project.
    pub song: usize,
    /// What kind of output file this is.
    pub kind: OutputKind,
    /// First zero-based track index for track files, `None` for mixdowns.
    pub track: Option<usize>,
    /// Zero-based track indices written to this file, in channel order.
    pub tracks: Vec<u32>,
    /// Number of audio channels in this file.
    pub channels: u16,
    /// Destination path.
    pub path: PathBuf,
    /// First wample written to this file.
    pub start_wample: u32,
    /// Number of wamples written to this file.
    pub wample_count: u32,
    /// One-based split part number, or `None` when the file is not split.
    pub part: Option<u32>,
}

/// Result of a completed transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyReport {
    /// Files written, in song then track order.
    pub files: Vec<PathBuf>,
    /// Total bytes written, including WAV headers.
    pub bytes: u64,
}

/// Errors raised while planning or running a Copy to PC transfer.
#[derive(Debug)]
pub enum TransferError {
    Sector(SectorError),
    Audio(AudioError),
    Io(io::Error),
    ProjectOutOfRange { project: usize, projects: usize },
    SongOutOfRange { song: usize, songs: usize },
    NoSongsInProject,
    NoTracksSelected,
    NoFilesPlanned,
    InvalidPlan(&'static str),
    OutputDirectoryMissing(PathBuf),
    WouldOverwrite(Vec<PathBuf>),
    RangeOutOfRange { start: u32, end: u32, total: u32 },
    InvalidSampleRate(u32),
    Cancelled,
}

impl fmt::Display for TransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sector(error) => write!(f, "{error}"),
            Self::Audio(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "{error}"),
            Self::ProjectOutOfRange { project, projects } => {
                write!(
                    f,
                    "project {project} is outside the drive's {projects} projects"
                )
            }
            Self::SongOutOfRange { song, songs } => {
                write!(f, "song {song} is outside the project's {songs} songs")
            }
            Self::NoSongsInProject => write!(f, "the selected project has no songs"),
            Self::NoTracksSelected => write!(f, "no tracks are selected for transfer"),
            Self::NoFilesPlanned => write!(f, "the current selection produces no files"),
            Self::InvalidPlan(reason) => write!(f, "invalid transfer plan: {reason}"),
            Self::OutputDirectoryMissing(path) => {
                write!(f, "output directory does not exist: {}", path.display())
            }
            Self::WouldOverwrite(paths) => {
                write!(f, "{} existing file(s) would be overwritten", paths.len())
            }
            Self::RangeOutOfRange { start, end, total } => write!(
                f,
                "range {start}..{end} is outside the song's {total} wamples"
            ),
            Self::InvalidSampleRate(rate) => {
                write!(f, "invalid sample rate: {rate} Hz")
            }
            Self::Cancelled => write!(f, "transfer cancelled"),
        }
    }
}

impl std::error::Error for TransferError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sector(error) => Some(error),
            Self::Audio(error) => Some(error),
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<SectorError> for TransferError {
    fn from(value: SectorError) -> Self {
        Self::Sector(value)
    }
}

impl From<AudioError> for TransferError {
    fn from(value: AudioError) -> Self {
        match value {
            AudioError::Cancelled => Self::Cancelled,
            other => Self::Audio(other),
        }
    }
}

impl From<io::Error> for TransferError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// Values available to a [`render_filename`] template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilenameParts<'a> {
    pub template: &'a str,
    pub project_name: &'a str,
    pub song_name: &'a str,
    pub volume_name: &'a str,
    pub project_number: usize,
    pub song_number: usize,
    pub track_number: usize,
    pub reel_offset: u32,
    pub timestamp: &'a str,
}

/// Render a filename template into a safe basename (without extension).
///
/// Supported tokens are `<pn>` (project name), `<sn>` (song name), `<p#>`
/// (two-digit project number), `<s#>` (two-digit song number), `<t#>`
/// (two-digit track number), `<vol>` (volume name) and `<time>` (caller
/// supplied timestamp). Path separators and other unsafe filename characters
/// are replaced with underscores.
pub fn render_filename(parts: &FilenameParts<'_>) -> String {
    let track = u32::try_from(parts.track_number)
        .unwrap_or(u32::MAX)
        .saturating_add(parts.reel_offset);
    let rendered = parts
        .template
        .replace("<pn>", parts.project_name)
        .replace("<sn>", parts.song_name)
        .replace("<p#>", &format!("{:02}", parts.project_number))
        .replace("<s#>", &format!("{:02}", parts.song_number))
        .replace("<t#+off>", &format!("{track:02}"))
        .replace("<t#>", &format!("{:02}", parts.track_number))
        .replace("<vol>", parts.volume_name)
        .replace("<time>", parts.timestamp);
    let safe: String = rendered
        .chars()
        .map(|ch| {
            if matches!(
                ch,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'
            ) || ch.is_control()
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let safe = safe.trim();
    if safe.is_empty() {
        "track".to_owned()
    } else {
        safe.to_owned()
    }
}

fn render_filename_with_prefix(parts: &FilenameParts<'_>, song_prefix: usize) -> String {
    let name = render_filename(parts);
    if song_prefix == 0 || parts.template.contains("<s#>") {
        return name;
    }
    format!("Song{song_prefix:02}-{name}")
}

fn render_track_filename(
    context: &TransferContext,
    job: &SongJob,
    options: &CopyOptions,
    track: usize,
    timestamp: &str,
    song_prefix: usize,
) -> String {
    let parts = FilenameParts {
        template: &options.filename_format,
        project_name: &context.project_name,
        song_name: &job.song.name(),
        volume_name: &context.volume_name,
        project_number: options.project,
        song_number: job.index + 1,
        track_number: track + 1,
        reel_offset: options.reel_offset,
        timestamp,
    };
    render_filename_with_prefix(&parts, song_prefix)
}

fn has_duplicate_song_names(context: &TransferContext) -> bool {
    let mut names = BTreeSet::new();
    context
        .songs
        .iter()
        .any(|job| !names.insert(job.song.name()))
}

fn selected_track_groups(job: &SongJob, options: &CopyOptions) -> Vec<Vec<usize>> {
    let track_count = (job.song.logical_channels() as usize).min(MAX_TRACKS);
    let selected: Vec<usize> = (0..track_count)
        .filter(|track| options.tracks.get(*track).copied().unwrap_or(false))
        .collect();
    let group_size = options
        .format
        .fixed_channels()
        .map(usize::from)
        .unwrap_or(selected.len());
    if group_size == 0 {
        return Vec::new();
    }
    selected
        .chunks(group_size)
        .map(|group| group.to_vec())
        .collect()
}

fn split_collision_paths(
    context: &TransferContext,
    options: &CopyOptions,
    timestamp: &str,
) -> Result<Vec<PathBuf>, TransferError> {
    if options.is_mixdown() {
        return Ok(Vec::new());
    }
    let extension = extension(options.format);
    let mut paths = BTreeSet::new();
    for job in &context.songs {
        let (_, count) = song_range(&job.song, options)?;
        if count == 0 {
            continue;
        }
        for group in selected_track_groups(job, options) {
            for song_prefix in 0..100 {
                let name =
                    render_track_filename(context, job, options, group[0], timestamp, song_prefix);
                paths.insert(options.output_dir.join(format!("{name}.{extension}")));
                paths.insert(options.output_dir.join(format!("{name}_part1.{extension}")));
            }
        }
    }
    Ok(paths.into_iter().collect())
}

/// Plan a transfer without writing any files.
pub fn plan_copy(
    image: impl AsRef<Path>,
    options: &CopyOptions,
) -> Result<Vec<PlannedFile>, TransferError> {
    with_context(image.as_ref(), options, |_, _, plan, _| Ok(plan.to_vec()))
}

/// Export the selected songs and tracks to WAV files.
///
/// Existing files are left untouched unless `overwrite` is true; in that case
/// [`TransferError::WouldOverwrite`] lists the conflicting paths, including
/// prefixed split-part names the C++ frontend probes before a transfer.
pub fn copy_to_pc(
    image: impl AsRef<Path>,
    options: &CopyOptions,
    overwrite: bool,
) -> Result<CopyReport, TransferError> {
    copy_to_pc_with_progress(image, options, overwrite, None, None)
}

/// Export selected songs and tracks with progress reporting and cancellation.
pub fn copy_to_pc_with_progress(
    image: impl AsRef<Path>,
    options: &CopyOptions,
    overwrite: bool,
    progress: Option<&dyn Fn(&TransferProgress)>,
    controller: Option<&TransferController>,
) -> Result<CopyReport, TransferError> {
    with_context(image.as_ref(), options, |fst, context, plan, timestamp| {
        if let Some(controller) = controller
            && controller.is_cancelled()
        {
            return Err(TransferError::Cancelled);
        }
        if !overwrite {
            let candidates = plan
                .iter()
                .map(|planned| planned.path.clone())
                .chain(split_collision_paths(context, options, timestamp)?);
            let existing: Vec<PathBuf> = candidates
                .filter(|path| path.is_file())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            if !existing.is_empty() {
                return Err(TransferError::WouldOverwrite(existing));
            }
        }
        let total_bytes = estimated_plan_bytes(context, plan, options);
        let mut monitor = TransferMonitor::new(0, total_bytes, progress, controller);
        monitor.report();
        let report = execute(fst, context, plan, options, &mut monitor)?;
        monitor.finish();
        Ok(report)
    })
}

type FstSource = WordSwapSource<Box<dyn SectorSource>>;

struct SongJob {
    index: usize,
    sector: u32,
    song: SongEntry,
}

struct TransferContext {
    superblock: Superblock,
    volume_name: String,
    project_name: String,
    songs: Vec<SongJob>,
}

struct TrackGroupPlan<'a> {
    context: &'a TransferContext,
    options: &'a CopyOptions,
    job: &'a SongJob,
    start: u32,
    count: u32,
    timestamp: &'a str,
    song_prefix: usize,
}

fn with_context<T>(
    image: &Path,
    options: &CopyOptions,
    action: impl FnOnce(
        &mut FstSource,
        &TransferContext,
        &[PlannedFile],
        &str,
    ) -> Result<T, TransferError>,
) -> Result<T, TransferError> {
    if !options.is_mixdown() && options.tracks.iter().all(|selected| !selected) {
        return Err(TransferError::NoTracksSelected);
    }
    std::fs::create_dir_all(&options.output_dir)?;
    if let Some(rate) = options.sample_rate
        && rate == 0
    {
        return Err(TransferError::InvalidSampleRate(rate));
    }

    let source = open_sector_source(image, OpenMode::ReadOnly)?;
    let mut fst = WordSwapSource::new(source);
    let context = load_context(&mut fst, options)?;
    let timestamp = options.timestamp.clone().unwrap_or_else(default_timestamp);
    let plan = build_plan(&context, options, &timestamp)?;
    action(&mut fst, &context, &plan, &timestamp)
}

fn load_context(
    fst: &mut FstSource,
    options: &CopyOptions,
) -> Result<TransferContext, TransferError> {
    let superblock = Superblock::read(fst)?;
    let drive = DriveInfo::read(fst)?;
    let project_count = drive.project_count.min(superblock.max_projects) as usize;
    if options.project == 0 || options.project > project_count {
        return Err(TransferError::ProjectOutOfRange {
            project: options.project,
            projects: project_count,
        });
    }

    let mut project_sector = None;
    let mut found = 0;
    for sector in drive
        .project_sectors(superblock.max_projects)
        .filter(|sector| *sector != 0)
    {
        found += 1;
        if found == options.project {
            project_sector = Some(sector);
            break;
        }
    }
    let project_sector = project_sector.ok_or(TransferError::ProjectOutOfRange {
        project: options.project,
        projects: project_count,
    })?;
    let project = ProjectInfo::read(fst, project_sector)?;

    let song_sectors: Vec<u32> = project
        .song_sectors(superblock.max_songs_per_project)
        .take(project.song_count.min(superblock.max_songs_per_project) as usize)
        .filter(|sector| *sector != 0)
        .collect();
    let song_indices: Vec<usize> = match options.song {
        Some(song) => {
            if song == 0 || song > song_sectors.len() {
                return Err(TransferError::SongOutOfRange {
                    song,
                    songs: song_sectors.len(),
                });
            }
            vec![song - 1]
        }
        None => (0..song_sectors.len()).collect(),
    };
    if song_indices.is_empty() {
        return Err(TransferError::NoSongsInProject);
    }

    let mut songs = Vec::new();
    for &index in &song_indices {
        let sector = song_sectors[index];
        let song = SongEntry::read(fst, sector)?;
        songs.push(SongJob {
            index,
            sector,
            song,
        });
    }

    Ok(TransferContext {
        superblock,
        volume_name: drive.volume_name(),
        project_name: project.name(),
        songs,
    })
}

fn build_plan(
    context: &TransferContext,
    options: &CopyOptions,
    timestamp: &str,
) -> Result<Vec<PlannedFile>, TransferError> {
    let mut used_names = BTreeSet::new();
    let mut plan = Vec::new();
    let prefix_songs =
        options.song.is_none() && context.songs.len() > 1 && has_duplicate_song_names(context);
    for job in &context.songs {
        let (start, count) = song_range(&job.song, options)?;
        if count == 0 {
            continue;
        }
        if options.is_mixdown() {
            plan.push(plan_mixdown(
                context,
                options,
                job,
                start,
                count,
                timestamp,
                &mut used_names,
            ));
            continue;
        }
        let song_prefix = if prefix_songs { job.index + 1 } else { 0 };
        for group in selected_track_groups(job, options) {
            let input = TrackGroupPlan {
                context,
                options,
                job,
                start,
                count,
                timestamp,
                song_prefix,
            };
            plan.extend(plan_track_group(&input, &group));
        }
    }
    if plan.is_empty() {
        return Err(TransferError::NoFilesPlanned);
    }
    Ok(plan)
}

fn plan_track_group(input: &TrackGroupPlan<'_>, group: &[usize]) -> Vec<PlannedFile> {
    let first = group[0];
    let name = render_track_filename(
        input.context,
        input.job,
        input.options,
        first,
        input.timestamp,
        input.song_prefix,
    );
    let channels = u16::try_from(group.len()).unwrap_or(u16::MAX);
    let kind = if channels == 1 {
        OutputKind::Track
    } else {
        OutputKind::Interleaved
    };
    let tracks: Vec<u32> = group.iter().map(|track| *track as u32).collect();
    split_ranges(
        input.context,
        input.job,
        input.start,
        input.count,
        input.options,
    )
    .into_iter()
    .map(|(part_start, part_count, part)| {
        let suffix = part.map_or_else(String::new, |number| format!("_part{number}"));
        PlannedFile {
            song: input.job.index,
            kind,
            track: Some(first),
            tracks: tracks.clone(),
            channels,
            path: input.options.output_dir.join(format!(
                "{name}{suffix}.{}",
                extension(input.options.format)
            )),
            start_wample: part_start,
            wample_count: part_count,
            part,
        }
    })
    .collect()
}

fn plan_mixdown(
    context: &TransferContext,
    options: &CopyOptions,
    job: &SongJob,
    start: u32,
    count: u32,
    timestamp: &str,
    used_names: &mut BTreeSet<String>,
) -> PlannedFile {
    let parts = FilenameParts {
        template: "<sn>_mixdown",
        project_name: &context.project_name,
        song_name: &job.song.name(),
        volume_name: &context.volume_name,
        project_number: options.project,
        song_number: job.index + 1,
        track_number: 1,
        reel_offset: options.reel_offset,
        timestamp,
    };
    let base = render_filename(&parts);
    let mut name = base.clone();
    let mut suffix = 0;
    while used_names.contains(&name) {
        suffix += 1;
        name = format!("{base}_{suffix}");
    }
    used_names.insert(name.clone());
    PlannedFile {
        song: job.index,
        kind: OutputKind::Mixdown,
        track: None,
        tracks: Vec::new(),
        channels: 2,
        path: options.output_dir.join(format!("{name}.wav")),
        start_wample: start,
        wample_count: count,
        part: None,
    }
}

fn split_ranges(
    context: &TransferContext,
    job: &SongJob,
    start: u32,
    count: u32,
    options: &CopyOptions,
) -> Vec<(u32, u32, Option<u32>)> {
    let whole = vec![(start, count, None)];
    let bytes_per_sample = u16::try_from(job.song.bit_depth_value())
        .ok()
        .and_then(sample_bytes);
    let Some(bytes_per_sample) = bytes_per_sample else {
        return whole;
    };
    if !options.autosplit || options.max_split_bytes == 0 || count == 0 {
        return whole;
    }
    let logical = song_chanmult(&job.song) as u64;
    let output_channels = options
        .format
        .fixed_channels()
        .map(u64::from)
        .unwrap_or(u64::from(job.song.logical_channels().max(1)));
    let bytes_per_wample = bytes_per_sample as u64 * logical * output_channels;
    let max_wamples = options.max_split_bytes / bytes_per_wample;
    let wamples_per_block = job
        .song
        .wamples_per_block(context.superblock.audio_block_sectors)
        .unwrap_or(count)
        .max(1);
    let step_blocks = (max_wamples / u64::from(wamples_per_block)).max(1);
    let mut ranges = Vec::new();
    let mut cursor = start;
    let end = start.saturating_add(count);
    while cursor < end {
        let next_boundary = (u64::from(cursor / wamples_per_block) + step_blocks)
            .saturating_mul(u64::from(wamples_per_block));
        let boundary = u32::try_from(next_boundary)
            .unwrap_or(u32::MAX)
            .min(end)
            .max(cursor.saturating_add(wamples_per_block).min(end));
        ranges.push((cursor, boundary - cursor));
        cursor = boundary;
    }
    let total = ranges.len();
    ranges
        .into_iter()
        .enumerate()
        .map(|(index, (range_start, range_count))| {
            let part = (total > 1).then_some((index + 1) as u32);
            (range_start, range_count, part)
        })
        .collect()
}

fn song_chanmult(song: &SongEntry) -> u32 {
    let logical = song.logical_channels().max(1);
    (u32::from(song.physical_channels) / logical).max(1)
}

fn estimated_plan_bytes(
    context: &TransferContext,
    plan: &[PlannedFile],
    options: &CopyOptions,
) -> u64 {
    let output_bytes_per_sample = u64::from(options.format.bits()) / 8;
    let mut total = 0u64;
    for file in plan {
        let Some(job) = context.songs.iter().find(|job| job.index == file.song) else {
            continue;
        };
        let output_bytes = match file.kind {
            OutputKind::Mixdown => 8,
            _ => u64::from(file.channels).saturating_mul(output_bytes_per_sample),
        };
        total = total.saturating_add(
            u64::from(file.wample_count)
                .saturating_mul(u64::from(song_chanmult(&job.song)))
                .saturating_mul(output_bytes),
        );
    }
    total
}

fn execute(
    fst: &mut FstSource,
    context: &TransferContext,
    plan: &[PlannedFile],
    options: &CopyOptions,
    monitor: &mut TransferMonitor<'_>,
) -> Result<CopyReport, TransferError> {
    let mut report = CopyReport {
        files: Vec::new(),
        bytes: 0,
    };
    for job in &context.songs {
        let files: Vec<&PlannedFile> = plan.iter().filter(|file| file.song == job.index).collect();
        if files.is_empty() {
            continue;
        }
        let allocation = context.superblock.read_file_allocation(fst, job.sector)?;
        let audio = SongAudio::new(context.superblock, job.song.clone(), allocation)?;
        let rate = options.sample_rate.unwrap_or(job.song.sample_rate);
        let block_sectors = u64::from(context.superblock.audio_block_sectors);
        let sector_count = fst.sector_count();
        let valid_blocks = audio
            .block_sectors()
            .iter()
            .take_while(|sector| sector.saturating_add(block_sectors) <= sector_count)
            .count();
        let valid_blocks = u32::try_from(valid_blocks).unwrap_or(u32::MAX);
        let available = valid_blocks.saturating_mul(audio.wamples_per_block());
        for file in files {
            let start_wample = file.start_wample.min(available);
            let count = file
                .wample_count
                .min(available.saturating_sub(start_wample));
            if count == 0 {
                continue;
            }
            let output = File::create(&file.path)?;
            let mut writer = BufWriter::new(output);
            let range = AudioRange {
                start_wample,
                count,
                output_bits: options.format.bits(),
                sample_rate: rate,
            };
            let container = options.format.container();
            match file.kind {
                OutputKind::Track => {
                    let track = file
                        .track
                        .ok_or(TransferError::InvalidPlan("track file has no track number"))?;
                    audio.write_track_audio_range(
                        fst.inner_mut(),
                        track as u32,
                        range,
                        container,
                        &mut writer,
                        monitor,
                    )?;
                }
                OutputKind::Interleaved => {
                    audio.write_interleaved_audio_range(
                        fst.inner_mut(),
                        &file.tracks,
                        range,
                        container,
                        &mut writer,
                        monitor,
                    )?;
                }
                OutputKind::Mixdown => {
                    let mut mix_range = range;
                    mix_range.sample_rate = job.song.sample_rate;
                    let mixer = options.mixer.clone().unwrap_or_else(|| {
                        crate::MixerState::new(
                            job.song.logical_channels() as usize,
                            job.song.effective_sample_rate(),
                        )
                    });
                    audio.write_mixdown_wav_range_with_mixer(
                        fst.inner_mut(),
                        mix_range,
                        &mut writer,
                        monitor,
                        &mixer,
                    )?;
                }
            }
            writer.flush()?;
            report.bytes += writer.get_ref().metadata()?.len();
            report.files.push(file.path.clone());
        }
    }
    Ok(report)
}

fn song_range(song: &SongEntry, options: &CopyOptions) -> Result<(u32, u32), TransferError> {
    let total = song.wamples;
    let start = options.start_wample.unwrap_or(0);
    let end = options.end_wample.unwrap_or(total);
    if start > total || end > total {
        return Err(TransferError::RangeOutOfRange { start, end, total });
    }
    if start < end {
        Ok((start, end - start))
    } else if start > end {
        Ok((end, start - end))
    } else {
        Ok((start, 0))
    }
}

fn extension(format: CopyFormat) -> &'static str {
    match format.container() {
        AudioContainer::Wav => "wav",
        AudioContainer::Aiff => "aif",
    }
}

fn default_timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    format_timestamp(seconds)
}

pub fn format_timestamp(seconds: u64) -> String {
    let seconds = i64::try_from(seconds).unwrap_or(i64::MAX);
    let days = seconds.div_euclid(86_400);
    let within_day = seconds.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    let year = year + i64::from(month <= 2);
    let hours = within_day / 3_600;
    let minutes = within_day % 3_600 / 60;
    let seconds = within_day % 60;
    format!("{year:04}-{month:02}-{day:02}_{hours:02}:{minutes:02}:{seconds:02}")
}

#[cfg(test)]
#[path = "transfer/tests.rs"]
mod tests;
