//! Read-only drive catalog used by command-line and GUI frontends.
//!
//! The catalog is a snapshot of the metadata needed to populate the Drive tab.
//! It deliberately contains no widgets, callbacks or terminal output so the
//! same model can be used by the current FLTK frontend and a future HTML UI.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::error::SectorError;
use crate::format::AUDIO_BLOCK_SECTORS;
use crate::fst::{
    DriveInfo, LOCATE_POINT_COUNT, ProjectInfo, SongEntry, Superblock, WordSwapSource,
};
use crate::sector::{SECTOR_SIZE, SectorSource};
use crate::{OpenMode, open_header_overlay, open_sector_source};

/// Metadata for one song in a drive catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongCatalog {
    /// Long song name, falling back to the legacy short name.
    pub name: String,
    /// Duration formatted as `HH:MM:SS.FF`.
    pub duration: String,
    /// Number of logical tracks.
    pub logical_channels: u32,
    /// Sample rate in samples per second.
    pub sample_rate: u32,
    /// Bit depth in bits.
    pub bit_depth: u32,
    /// Whether the song is marked write-protected.
    pub write_protected: bool,
    /// Per-logical-track slip in samples, in song order.
    pub track_slips: Vec<i32>,
    /// Locate-point labels in the same format as the C++ UI, including `END`.
    pub locate_points: Vec<String>,
    /// Raw eight-byte locate-point names, including the virtual `END` name.
    pub locate_point_names: Vec<String>,
    /// Wample offsets corresponding to [`Self::locate_points`].
    pub locate_point_wamples: Vec<u32>,
    /// Recorded song size in mebibytes, rounded down like the C++ catalog.
    pub recorded_size_mb: u64,
    /// Allocated song size in mebibytes, rounded down like the C++ catalog.
    pub allocated_size_mb: u64,
}

impl SongCatalog {
    /// Playback sample rate used by track-slip values.
    pub fn effective_rate(&self) -> u32 {
        crate::track_slip_rate(self.sample_rate)
    }
}

/// Catalog display options controlled by the Tools > Options dialog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CatalogOptions {
    /// `0` disables locate points, `1` lists non-zero points, `2` lists all.
    pub locate_points: u8,
    /// `0` disables sizes, `1` recorded, `2` allocated, `3` both.
    pub song_size: u8,
}

/// Metadata for one project in a drive catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectCatalog {
    /// Project name.
    pub name: String,
    /// Songs in project order.
    pub songs: Vec<SongCatalog>,
}

/// Options used when opening a catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogOpenOptions {
    /// Read/write mode for the underlying source.
    pub mode: OpenMode,
    /// Optional header file overlaid on the leading metadata sectors.
    pub header_path: Option<PathBuf>,
    /// Accept a source whose FST metadata cannot be parsed.
    pub force: bool,
}

impl Default for CatalogOpenOptions {
    fn default() -> Self {
        Self::new(OpenMode::ReadOnly)
    }
}

impl CatalogOpenOptions {
    /// Open normally in `mode`.
    pub fn new(mode: OpenMode) -> Self {
        Self {
            mode,
            header_path: None,
            force: false,
        }
    }

    /// Open even when the FST metadata is invalid.
    pub fn forced(mode: OpenMode) -> Self {
        Self {
            force: true,
            ..Self::new(mode)
        }
    }

    /// Open `header_path` as metadata over `mode`.
    pub fn with_header(mode: OpenMode, header_path: impl AsRef<Path>) -> Self {
        Self {
            header_path: Some(header_path.as_ref().to_path_buf()),
            ..Self::new(mode)
        }
    }
}

/// Snapshot of an opened HD24 drive or drive image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveCatalog {
    /// Path used to open the drive.
    pub path: PathBuf,
    /// Header file supplying the leading metadata sectors, when overlaid.
    pub header_path: Option<PathBuf>,
    /// Whether the source was force-opened because its FST was invalid.
    pub forced: bool,
    /// Volume name from the drive info block.
    pub volume_name: String,
    /// File-system version, for example `1.10`.
    pub fs_version: String,
    /// Number of projects reported by the drive.
    pub project_count: u32,
    /// Number of clusters currently free in the superblock's allocatable area.
    pub free_clusters: u64,
    /// Size of one allocation cluster in sectors.
    pub cluster_size_sectors: u64,
    /// Projects and songs in drive order.
    pub projects: Vec<ProjectCatalog>,
}

impl DriveCatalog {
    /// Create an empty catalog for a UI with no drive selected.
    pub fn empty() -> Self {
        Self {
            path: PathBuf::new(),
            header_path: None,
            forced: false,
            volume_name: "No drive selected".to_owned(),
            fs_version: "-".to_owned(),
            project_count: 0,
            free_clusters: 0,
            cluster_size_sectors: 0,
            projects: Vec::new(),
        }
    }

    /// Open `path` and read its complete catalog.
    pub fn open(path: impl AsRef<Path>, mode: OpenMode) -> Result<Self, SectorError> {
        Self::open_with_options(path, CatalogOpenOptions::new(mode))
    }

    /// Open `path` with force/header options and read its complete catalog.
    pub fn open_with_options(
        path: impl AsRef<Path>,
        options: CatalogOpenOptions,
    ) -> Result<Self, SectorError> {
        let path = path.as_ref().to_path_buf();
        let source = open_sector_source(&path, options.mode)?;
        Self::open_from_source(source, path, options)
    }

    /// Read a catalog from an existing sector source, preserving its undo state.
    pub fn open_with_source<S: SectorSource>(
        source: S,
        path: impl AsRef<Path>,
        options: CatalogOpenOptions,
    ) -> Result<Self, SectorError> {
        Self::open_from_source(source, path.as_ref().to_path_buf(), options)
    }

    fn open_from_source<S: SectorSource>(
        source: S,
        path: PathBuf,
        options: CatalogOpenOptions,
    ) -> Result<Self, SectorError> {
        let sector_count = source.sector_count();

        if let Some(header_path) = options.header_path.as_ref() {
            let overlay = open_header_overlay(header_path, &path)?;
            let mut catalog = read_catalog(&mut WordSwapSource::new(overlay))?;
            catalog.path = path;
            catalog.header_path = Some(header_path.clone());
            catalog.forced = options.force;
            return Ok(catalog);
        }

        let mut fst = WordSwapSource::new(source);
        match read_catalog(&mut fst) {
            Ok(mut catalog) => {
                catalog.path = path;
                catalog.forced = options.force;
                Ok(catalog)
            }
            Err(error) if options.force && is_fst_metadata_error(&error) => {
                Ok(forced_catalog(path, sector_count))
            }
            Err(error) => Err(error),
        }
    }

    /// Approximate number of free bytes in this drive catalog.
    pub fn free_bytes(&self) -> u64 {
        self.free_clusters
            .saturating_mul(self.cluster_size_sectors)
            .saturating_mul(SECTOR_SIZE as u64)
    }

    /// Approximate recording time left at `rate` and `tracks`.
    ///
    /// This mirrors the original `hd24fs::freespace` estimate: free bytes are
    /// divided by three bytes per sample, then by the requested rate and track
    /// count. It is a preview, not a guarantee.
    pub fn free_seconds(&self, rate: u32, tracks: u32) -> u64 {
        Self::free_seconds_for_bytes(self.free_bytes(), rate, tracks)
    }

    /// Convert free bytes to recording seconds for the requested sample rate
    /// and track count. Zero rates or track counts report no available time.
    pub fn free_seconds_for_bytes(free_bytes: u64, rate: u32, tracks: u32) -> u64 {
        if rate == 0 || tracks == 0 {
            return 0;
        }
        let samples = free_bytes / 3;
        samples / u64::from(rate) / u64::from(tracks)
    }

    /// Approximate recording time left formatted for the drive tab.
    pub fn free_space_string(&self, rate: u32, tracks: u32) -> String {
        let seconds = self.free_seconds(rate, tracks);
        let hours = seconds / 3600;
        let minutes = (seconds % 3600) / 60;
        let secs = seconds % 60;
        format!("{hours} hr {minutes:02} min {secs:02} sec")
    }

    /// Render the drive contents as a plain-text catalog.
    pub fn catalog_text(&self) -> String {
        self.catalog_text_with_options(CatalogOptions::default())
    }

    /// Render the catalog with locate-point and song-size options applied.
    pub fn catalog_text_with_options(&self, options: CatalogOptions) -> String {
        if self.path.as_os_str().is_empty() {
            return "     No valid HD24 drive is connected.\n\
                    Use File > Open drive image... to select one.\n"
                .to_owned();
        }
        let mut text = String::new();
        let _ = writeln!(text, "     Volume name            : {}", self.volume_name);
        let _ = writeln!(text, "     Number of projects     : {}", self.project_count);
        for (project_index, project) in self.projects.iter().enumerate() {
            let _ = writeln!(
                text,
                "     ======================================================================"
            );
            let _ = writeln!(text, "     Project {}: {}", project_index + 1, project.name);
            if project.songs.is_empty() {
                let _ = writeln!(text, "      There are no songs in this project.");
                continue;
            }
            for (song_index, song) in project.songs.iter().enumerate() {
                let marker = if song.write_protected { "*" } else { "" };
                let _ = writeln!(
                    text,
                    "       {:>2}: {:<35}{}, {:>2}ch. {} Hz{}",
                    song_index + 1,
                    song.name,
                    song.duration,
                    song.logical_channels,
                    song.sample_rate,
                    marker
                );
                let listed = append_locate_points(&mut text, song, options.locate_points);
                append_song_size(&mut text, song, options.song_size);
                if listed {
                    let _ = writeln!(text);
                }
            }
        }
        text
    }
}

/// Read the zero-based project index stored as the drive's default selection.
///
/// Returns `None` when the pointer is unset or the metadata cannot be read.
pub fn last_project_index(path: impl AsRef<Path>) -> Result<Option<usize>, SectorError> {
    let source = open_sector_source(path, OpenMode::ReadOnly)?;
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst)?;
    let drive = DriveInfo::read(&mut fst)?;
    Ok(drive.last_project_index(superblock.max_projects))
}

/// Read the one-based song id stored as a project's default selection.
///
/// Returns `None` when the pointer is unset, the project is missing, or the
/// metadata cannot be read. Song id zero is reserved for "All songs".
pub fn last_song_index(
    path: impl AsRef<Path>,
    project_index: usize,
) -> Result<Option<usize>, SectorError> {
    if project_index == 0 {
        return Ok(None);
    }
    let source = open_sector_source(path, OpenMode::ReadOnly)?;
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst)?;
    let drive = DriveInfo::read(&mut fst)?;
    let Some(project_sector) = drive
        .project_sectors(superblock.max_projects)
        .nth(project_index - 1)
        .filter(|sector| *sector != 0)
    else {
        return Ok(None);
    };
    let project = ProjectInfo::read(&mut fst, project_sector)?;
    Ok(project.last_song_id(superblock.max_songs_per_project))
}

fn append_locate_points(text: &mut String, song: &SongCatalog, mode: u8) -> bool {
    if mode != 1 && mode != 2 {
        return false;
    }
    let count = song
        .locate_point_wamples
        .len()
        .min(song.locate_point_names.len());
    let mut listed = false;
    for index in 0..count {
        let wample = song.locate_point_wamples[index];
        if mode == 1 && wample == 0 {
            continue;
        }
        let duration = format_duration(wample, song.sample_rate);
        let _ = writeln!(
            text,
            "                {index:02}: {}    {duration}",
            song.locate_point_names[index].trim()
        );
        listed = true;
    }
    listed
}

fn append_song_size(text: &mut String, song: &SongCatalog, mode: u8) {
    let label = match mode {
        1 => "                              Recorded size: ",
        2 => "                             Allocated size: ",
        3 => "                  Recorded / Allocated size: ",
        _ => return,
    };
    let recorded = if mode & 1 == 1 {
        format!("{:>12}M", song.recorded_size_mb)
    } else {
        "            ".to_owned()
    };
    let allocated = if mode & 2 == 2 {
        format!("{:>12}M", song.allocated_size_mb)
    } else {
        " ".to_owned()
    };
    let _ = writeln!(text, "{label}{recorded}  {allocated}");
}

/// Format wamples as `HH:MM:SS.FF` (30 fps frames), user-facing timecode.
pub fn format_wamples_timecode(wamples: u32, sample_rate: u32) -> String {
    format_duration(wamples, sample_rate)
}

fn format_duration(wamples: u32, sample_rate: u32) -> String {
    let rate = if sample_rate >= 88_200 {
        sample_rate / 2
    } else {
        sample_rate
    };
    if rate == 0 {
        return "00:00:00.00".to_owned();
    }
    let seconds = u64::from(wamples) / u64::from(rate);
    let frames = 30 * u64::from(wamples % rate) / u64::from(rate);
    format!(
        "{:02}:{:02}:{:02}.{frames:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

fn read_catalog(fst: &mut impl crate::sector::SectorSource) -> Result<DriveCatalog, SectorError> {
    let superblock = Superblock::read(fst)?;
    let drive = DriveInfo::read(fst)?;
    let usage = superblock.read_drive_usage(fst)?;
    let cluster_count = superblock.cluster_count();
    let free_clusters =
        u64::from(cluster_count).saturating_sub(usage.used_clusters_within(cluster_count));
    let project_count = drive.project_count.min(superblock.max_projects);
    let projects = read_projects(fst, &superblock, &drive, project_count)?;

    Ok(DriveCatalog {
        path: PathBuf::new(),
        header_path: None,
        forced: false,
        volume_name: drive.volume_name(),
        fs_version: format_fs_version(superblock.version),
        project_count,
        free_clusters,
        cluster_size_sectors: superblock.cluster_size_sectors(),
        projects,
    })
}

fn forced_catalog(path: PathBuf, sector_count: u64) -> DriveCatalog {
    let cluster_size_sectors = u64::from(AUDIO_BLOCK_SECTORS);
    DriveCatalog {
        path,
        header_path: None,
        forced: true,
        volume_name: "Forced device".to_owned(),
        fs_version: "-".to_owned(),
        project_count: 0,
        free_clusters: sector_count.saturating_sub(1) / cluster_size_sectors,
        cluster_size_sectors,
        projects: Vec::new(),
    }
}

fn is_fst_metadata_error(error: &SectorError) -> bool {
    matches!(
        error,
        SectorError::InvalidSuperblock(_)
            | SectorError::InvalidMetadata(_)
            | SectorError::OutOfRange { .. }
            | SectorError::Io(_)
    )
}

fn read_projects(
    fst: &mut impl crate::sector::SectorSource,
    superblock: &Superblock,
    drive: &DriveInfo,
    project_count: u32,
) -> Result<Vec<ProjectCatalog>, SectorError> {
    let mut projects = Vec::new();
    for sector in drive
        .project_sectors(superblock.max_projects)
        .take(project_count as usize)
    {
        if sector == 0 {
            continue;
        }
        let project = ProjectInfo::read(fst, sector)?;
        let song_count = project.song_count.min(superblock.max_songs_per_project);
        let mut songs = Vec::new();
        for song_sector in project
            .song_sectors(superblock.max_songs_per_project)
            .take(song_count as usize)
        {
            if song_sector == 0 {
                continue;
            }
            let song = SongEntry::read(fst, song_sector)?;
            songs.push(song_catalog(&song, superblock.cluster_size_sectors()));
        }
        projects.push(ProjectCatalog {
            name: project.name(),
            songs,
        });
    }
    Ok(projects)
}

fn song_catalog(song: &SongEntry, cluster_size_sectors: u64) -> SongCatalog {
    let (locate_points, locate_point_names, locate_point_wamples) = locate_point_data(song);
    let bytes_per_sample: u8 = match song.bit_depth_value() {
        16 => 2,
        32 => 4,
        _ => 3,
    };
    let recorded_bytes = u64::from(bytes_per_sample)
        .saturating_mul(u64::from(song.physical_channels))
        .saturating_mul(u64::from(song.wamples));
    let cluster_bytes = cluster_size_sectors.saturating_mul(SECTOR_SIZE as u64);
    let allocated_bytes = if cluster_bytes == 0 {
        recorded_bytes
    } else {
        recorded_bytes.div_ceil(cluster_bytes) * cluster_bytes
    };
    SongCatalog {
        name: song.name(),
        duration: song.duration_string(30),
        logical_channels: song.logical_channels(),
        sample_rate: song.sample_rate,
        bit_depth: song.bit_depth_value(),
        write_protected: song.is_write_protected(),
        track_slips: (0..song.logical_channels() as usize)
            .map(|track| song.track_slip(track))
            .collect(),
        locate_points,
        locate_point_names,
        locate_point_wamples,
        recorded_size_mb: recorded_bytes / (1024 * 1024),
        allocated_size_mb: allocated_bytes / (1024 * 1024),
    }
}

fn locate_point_data(song: &SongEntry) -> (Vec<String>, Vec<String>, Vec<u32>) {
    let mut labels = Vec::with_capacity(LOCATE_POINT_COUNT + 1);
    let mut names = Vec::with_capacity(LOCATE_POINT_COUNT + 1);
    let mut wamples = Vec::with_capacity(LOCATE_POINT_COUNT + 1);
    for index in 0..LOCATE_POINT_COUNT {
        let Some(point) = song.locate_point(index) else {
            continue;
        };
        let duration = song.duration_string_at(point.timecode, 30);
        let name = point.name();
        if index == 0 {
            let displayed = name.trim();
            let displayed = if displayed.is_empty() {
                "START"
            } else {
                displayed
            };
            labels.push(format!("{displayed}: {duration}"));
        } else {
            labels.push(format!("{index:02}: +{duration}  {}", name.trim()));
        }
        names.push(name);
        wamples.push(point.timecode);
    }
    labels.push(format!(
        "END: +{}",
        song.duration_string_at(song.wamples, 30)
    ));
    names.push("END".to_owned());
    wamples.push(song.wamples);
    (labels, names, wamples)
}

fn format_fs_version(version: [u8; 4]) -> String {
    let major = char::from(version[0]);
    let minor = String::from_utf8_lossy(&version[1..]).trim().to_string();
    format!("{major}.{minor}")
}

#[cfg(test)]
#[path = "catalog/tests.rs"]
mod tests;
