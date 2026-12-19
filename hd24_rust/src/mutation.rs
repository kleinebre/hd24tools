//! Safe high-level metadata mutations.
//!
//! Mutations always open the source through [`open_sector_source`], so they
//! honor Drive Safety, retry failed device writes read-only, and keep smart
//! images sparse.

use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;

use crate::error::SectorError;
use crate::format::{finalize_metadata_block, set_names};
use crate::fst::commit::{FST_AREA_END_SECTOR, commit_sectors};
use crate::fst::{
    AUDIO_BLOCKS_OFFSET, BitTable, DRIVE_INFO_SECTOR, DRIVE_LAST_PROJECT_OFFSET,
    DRIVE_PROJECT_COUNT_OFFSET, DRIVE_PROJECT_LIST_OFFSET, DriveInfo, FileAllocationEntry,
    FileAllocationTable, LOCATE_NAME_LEN, LOCATE_POINT_BYTES, LOCATE_POINT_COUNT,
    LOCATE_POINTS_OFFSET, MAX_AUDIO_BLOCKS, MAX_PROJECT_ENTRIES, MAX_SONGS_PER_PROJECT,
    PROJECT_LAST_SONG_OFFSET, PROJECT_LONG_NAME_OFFSET, PROJECT_SONG_COUNT_OFFSET,
    PROJECT_SONG_LIST_OFFSET, ProjectInfo, SAMPLE_RATE_OFFSET, SONG_INFO_BYTES, SONG_LENGTH_OFFSET,
    SONG_LONG_NAME_OFFSET, SONG_MAX_TRACKS, SONG_SHORT_NAME_OFFSET,
    SUPERBLOCK_CURRENT_SONGS_OFFSET, SUPERBLOCK_FREE_CLUSTERS_OFFSET, SongEntry, Superblock,
    TRACK_SLIP_OFFSET, VOLUME_OFFSET, WRITE_PROTECT_BIT, WRITE_PROTECT_OFFSET, WordSwapSource,
    build_empty_song, physical_track_slot, track_slip_limit,
};
use crate::recording::LocateEdit;
use crate::sector::{SECTOR_SIZE, SectorSource};
use crate::{OpenMode, open_sector_source};

type TrackedSource<S = Box<dyn SectorSource>> = WordSwapSource<DirtySectorSource<S>>;

static RECORDING_RESERVATIONS: OnceLock<Mutex<BTreeSet<(PathBuf, u32)>>> = OnceLock::new();

fn recording_reservations() -> MutexGuard<'static, BTreeSet<(PathBuf, u32)>> {
    let mutex = RECORDING_RESERVATIONS.get_or_init(|| Mutex::new(BTreeSet::new()));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

struct DirtySectorSource<S> {
    inner: S,
    dirty: Vec<u32>,
}

impl<S> DirtySectorSource<S> {
    fn new(inner: S) -> Self {
        Self {
            inner,
            dirty: Vec::new(),
        }
    }
}

impl<S: SectorSource> SectorSource for DirtySectorSource<S> {
    fn sector_count(&self) -> u64 {
        self.inner.sector_count()
    }

    fn is_writable(&self) -> bool {
        self.inner.is_writable()
    }

    fn description(&self) -> &'static str {
        self.inner.description()
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        self.inner.read_sectors(start, buffer)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        let written = self.inner.write_sectors(start, buffer)?;
        for offset in 0..written as u64 {
            let Ok(sector) = u32::try_from(start + offset) else {
                continue;
            };
            if sector < FST_AREA_END_SECTOR {
                self.dirty.push(sector);
            }
        }
        Ok(written)
    }

    fn sync(&mut self) -> Result<(), SectorError> {
        self.inner.sync()
    }
}

fn mutate_with_commit<T>(
    path: impl AsRef<Path>,
    operation: impl FnOnce(&mut TrackedSource) -> Result<T, SectorError>,
) -> Result<T, SectorError> {
    let source = open_sector_source(path, OpenMode::ReadWrite)?;
    let mut tracked = WordSwapSource::new(DirtySectorSource::new(source));
    let result = operation(&mut tracked)?;
    let mut tracked = tracked.into_inner();
    let dirty = std::mem::take(&mut tracked.dirty);
    commit_sectors(&mut tracked, &dirty, false)?;
    Ok(result)
}

fn mutate_source_with_commit<T, S: SectorSource>(
    source: &mut S,
    operation: impl FnOnce(&mut TrackedSource<&mut S>) -> Result<T, SectorError>,
) -> Result<T, SectorError> {
    let mut tracked = WordSwapSource::new(DirtySectorSource::new(source));
    let result = operation(&mut tracked)?;
    let mut tracked = tracked.into_inner();
    let dirty = std::mem::take(&mut tracked.dirty);
    commit_sectors(&mut tracked, &dirty, false)?;
    Ok(result)
}

/// Rename the volume label of a writable drive or drive image.
///
/// The long name is truncated to 64 bytes and the obsolete FST 1.0 short name
/// is updated too, matching the C++ `hd24fs::setvolumename` behaviour. The
/// drive info sector checksum and signature are rewritten before the sector is
/// persisted.
pub fn set_volume_name(path: impl AsRef<Path>, name: &str) -> Result<(), SectorError> {
    mutate_with_commit(path, |fst| set_volume_name_on_source(fst, name))
}

/// Rename a project in a writable drive or drive image.
///
/// `project_index` is 1-based, matching the UI. The long name is truncated to
/// 64 bytes and the obsolete FST 1.0 short name is updated too.
pub fn set_project_name(
    path: impl AsRef<Path>,
    project_index: usize,
    name: &str,
) -> Result<(), SectorError> {
    mutate_with_commit(path, |fst| {
        set_project_name_on_source(fst, project_index, name)
    })
}

fn set_volume_name_on_source(
    source: &mut impl SectorSource,
    name: &str,
) -> Result<(), SectorError> {
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let mut sector = [0u8; SECTOR_SIZE];
    source.read_sector(DRIVE_INFO_SECTOR, &mut sector)?;
    set_names(&mut sector, VOLUME_OFFSET, 0, name);
    finalize_metadata_block(&mut sector, DRIVE_INFO_SECTOR as u32)?;
    source.write_sector(DRIVE_INFO_SECTOR, &sector)
}

/// Rename a song in a writable drive or drive image.
///
/// `project_index` and `song_index` are 1-based, matching the UI. The long name
/// is truncated to 64 bytes and the obsolete FST 1.0 short name is updated too.
pub fn set_song_name(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    name: &str,
) -> Result<(), SectorError> {
    mutate_with_commit(path, |fst| {
        set_song_name_on_source(fst, project_index, song_index, name)
    })
}

/// Change a song's write-protect flag on a writable drive or drive image.
///
/// `project_index` and `song_index` are 1-based, matching the UI. This mirrors
/// the C++ song lock checkbox: only the write-protect bit changes, and the song
/// metadata signature and checksum are rewritten before the sector is saved.
pub fn set_song_write_protected(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    protected: bool,
) -> Result<(), SectorError> {
    mutate_with_commit(path, |fst| {
        set_song_write_protected_on_source(fst, project_index, song_index, protected)
    })
}

fn set_song_write_protected_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
    protected: bool,
) -> Result<(), SectorError> {
    if project_index == 0 || song_index == 0 {
        return Err(SectorError::InvalidMetadata("index is one-based"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let mut song = locate_song(source, project_index, song_index)?;
    set_write_protect_flag(&mut song.song_buffer, protected);
    finalize_metadata_block(&mut song.song_buffer, song.song_sector)?;
    source
        .write_sectors(song.song_sector as u64, &song.song_buffer)
        .map(|_| ())
}

/// Set one logical track's slip in a song's ADATFS metadata.
///
/// `project_index` and `song_index` are 1-based, matching the UI.
/// `track_index` is 0-based and refers to a logical track. `samples` is
/// clamped to the ADATFS range of +/-170 ms at the song's effective rate.
/// At 88.2/96 kHz both physical slots of the track pair are updated.
/// Returns the value actually stored.
pub fn set_song_track_slip(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    track_index: usize,
    samples: i32,
) -> Result<i32, SectorError> {
    mutate_with_commit(path, |fst| {
        set_song_track_slip_on_source(fst, project_index, song_index, track_index, samples)
    })
}

pub(crate) fn set_song_track_slip_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
    track_index: usize,
    samples: i32,
) -> Result<i32, SectorError> {
    if project_index == 0 || song_index == 0 {
        return Err(SectorError::InvalidMetadata("index is one-based"));
    }
    if track_index >= SONG_MAX_TRACKS {
        return Err(SectorError::InvalidMetadata("track index is out of range"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let mut song = locate_song(source, project_index, song_index)?;
    if song.song.is_write_protected() {
        return Err(SectorError::InvalidMetadata("song is write protected"));
    }
    let rate = song.song.sample_rate;
    let limit = track_slip_limit(rate);
    let stored = samples.clamp(-limit, limit);
    let primary = physical_track_slot(track_index, rate).ok_or(SectorError::InvalidMetadata(
        "track index is out of range for this sample rate",
    ))?;
    let mut slots = vec![primary];
    if rate >= 88_200 && primary + 1 < SONG_MAX_TRACKS {
        slots.push(primary + 1);
    }
    for slot in slots {
        let offset = TRACK_SLIP_OFFSET + slot * 4;
        song.song_buffer[offset..offset + 4].copy_from_slice(&stored.to_be_bytes());
    }
    finalize_metadata_block(&mut song.song_buffer, song.song_sector)?;
    source
        .write_sectors(song.song_sector as u64, &song.song_buffer)
        .map(|_| stored)
}

/// Re-stamp an existing song's sample rate without resampling audio.
///
/// `project_index` and `song_index` are 1-based, matching the UI. Only the C++
/// compatible 44.1/48 kHz and 88.2/96 kHz pairs are accepted. The song's other
/// metadata and audio data are unchanged.
pub fn set_song_sample_rate(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    sample_rate: u32,
) -> Result<(), SectorError> {
    mutate_with_commit(path, |fst| {
        set_song_sample_rate_on_source(fst, project_index, song_index, sample_rate)
    })
}

fn set_song_sample_rate_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
    sample_rate: u32,
) -> Result<(), SectorError> {
    if project_index == 0 || song_index == 0 {
        return Err(SectorError::InvalidMetadata("index is one-based"));
    }
    if !matches!(sample_rate, 44_100 | 48_000 | 88_200 | 96_000) {
        return Err(SectorError::InvalidMetadata("unsupported sample rate"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let mut song = locate_song(source, project_index, song_index)?;
    let entry = SongEntry::parse(&song.song_buffer);
    let pair_ok = matches!(
        (entry.sample_rate, sample_rate),
        (44_100, 48_000) | (48_000, 44_100) | (88_200, 96_000) | (96_000, 88_200)
    );
    if !pair_ok {
        return Err(SectorError::InvalidMetadata(
            "sample rate can only be re-stamped within a compatible pair",
        ));
    }
    write_u32_be(&mut song.song_buffer, SAMPLE_RATE_OFFSET, sample_rate << 8);
    finalize_metadata_block(&mut song.song_buffer, song.song_sector)?;
    source
        .write_sectors(song.song_sector as u64, &song.song_buffer)
        .map(|_| ())
}

/// Set one song locate point to a wample offset.
///
/// `project_index` and `song_index` are 1-based, matching the UI.
/// `locate_index` is 0-based, matching the HD24 locate-point table. This mirrors
/// the C++ `hd24song::setlocatepos` call made by the Recorder locate buttons.
pub fn set_song_locate_position(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    locate_index: usize,
    wamples: u32,
) -> Result<u32, SectorError> {
    mutate_with_commit(path, |fst| {
        set_song_locate_position_on_source(fst, project_index, song_index, locate_index, wamples)
    })
}

pub fn set_song_locate_position_with_source<S: SectorSource>(
    source: &mut S,
    project_index: usize,
    song_index: usize,
    locate_index: usize,
    wamples: u32,
) -> Result<u32, SectorError> {
    mutate_source_with_commit(source, |fst| {
        set_song_locate_position_on_source(fst, project_index, song_index, locate_index, wamples)
    })
}

pub(crate) fn set_song_locate_position_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
    locate_index: usize,
    wamples: u32,
) -> Result<u32, SectorError> {
    set_song_locate_fields_on_source(
        source,
        project_index,
        song_index,
        locate_index,
        wamples,
        None,
    )
}

/// Set one song locate point name and position together.
///
/// `project_index` and `song_index` are 1-based, matching the UI.
/// `locate_index` is 0-based. Names are truncated to eight bytes and padded
/// with spaces, matching the C++ `hd24song::setlocatename` behaviour.
pub fn set_song_locate_point(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    locate_index: usize,
    wamples: u32,
    name: &str,
) -> Result<u32, SectorError> {
    mutate_with_commit(path, |fst| {
        set_song_locate_point_on_source(fst, project_index, song_index, locate_index, wamples, name)
    })
}

pub fn set_song_locate_point_with_source<S: SectorSource>(
    source: &mut S,
    project_index: usize,
    song_index: usize,
    locate_index: usize,
    wamples: u32,
    name: &str,
) -> Result<u32, SectorError> {
    mutate_source_with_commit(source, |fst| {
        set_song_locate_point_on_source(fst, project_index, song_index, locate_index, wamples, name)
    })
}

pub(crate) fn set_song_locate_point_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
    locate_index: usize,
    wamples: u32,
    name: &str,
) -> Result<u32, SectorError> {
    set_song_locate_fields_on_source(
        source,
        project_index,
        song_index,
        locate_index,
        wamples,
        Some(name),
    )
}

fn write_locate_position(
    buffer: &mut [u8],
    locate_index: usize,
    wamples: u32,
) -> Result<(), SectorError> {
    if locate_index >= LOCATE_POINT_COUNT {
        return Err(SectorError::InvalidMetadata("locate index is out of range"));
    }
    let offset = LOCATE_POINTS_OFFSET + locate_index * LOCATE_POINT_BYTES;
    write_u32_be(buffer, offset, wamples);
    Ok(())
}

fn set_song_locate_fields_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
    locate_index: usize,
    wamples: u32,
    name: Option<&str>,
) -> Result<u32, SectorError> {
    if project_index == 0 || song_index == 0 {
        return Err(SectorError::InvalidMetadata("index is one-based"));
    }
    if locate_index >= LOCATE_POINT_COUNT {
        return Err(SectorError::InvalidMetadata("locate index is out of range"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let mut song = locate_song(source, project_index, song_index)?;
    if song.song.is_write_protected() {
        return Err(SectorError::InvalidMetadata("song is write protected"));
    }
    let offset = LOCATE_POINTS_OFFSET + locate_index * LOCATE_POINT_BYTES;
    write_locate_position(&mut song.song_buffer, locate_index, wamples)?;
    if let Some(name) = name {
        let bytes = padded_locate_name(name);
        let name_offset = offset + 4;
        song.song_buffer[name_offset..name_offset + LOCATE_NAME_LEN].copy_from_slice(&bytes);
    }
    finalize_metadata_block(&mut song.song_buffer, song.song_sector)?;
    source
        .write_sectors(song.song_sector as u64, &song.song_buffer)
        .map(|_| wamples)
}

fn padded_locate_name(name: &str) -> [u8; LOCATE_NAME_LEN] {
    let mut bytes = [b' '; LOCATE_NAME_LEN];
    let mut length = name.len().min(LOCATE_NAME_LEN);
    while length > 0 && !name.is_char_boundary(length) {
        length -= 1;
    }
    bytes[..length].copy_from_slice(&name.as_bytes()[..length]);
    bytes
}

fn set_write_protect_flag(buffer: &mut [u8; SONG_INFO_BYTES], protected: bool) {
    let flag = &mut buffer[WRITE_PROTECT_OFFSET];
    if protected {
        *flag |= WRITE_PROTECT_BIT;
    }
    if !protected {
        *flag &= !WRITE_PROTECT_BIT;
    }
}

fn set_project_name_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    name: &str,
) -> Result<(), SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let superblock = Superblock::read(source)?;
    let drive = DriveInfo::read(source)?;
    let project_sector = drive
        .project_sectors(superblock.max_projects)
        .nth(project_index - 1)
        .filter(|sector| *sector != 0)
        .ok_or(SectorError::InvalidMetadata(
            "project index is out of range",
        ))?;

    let mut sector = [0u8; SECTOR_SIZE];
    source.read_sector(project_sector as u64, &mut sector)?;
    set_names(&mut sector, PROJECT_LONG_NAME_OFFSET, 0, name);
    finalize_metadata_block(&mut sector, project_sector)?;
    source.write_sector(project_sector as u64, &sector)
}

/// Remember a project as the drive's default selection.
///
/// `project_index` is 1-based, matching the UI. This mirrors C++
/// `hd24fs::lastprojectid`: the project's sector pointer is written to the
/// drive info sector, the checksum is refreshed, and a commit is performed.
pub fn set_last_project(path: impl AsRef<Path>, project_index: usize) -> Result<(), SectorError> {
    mutate_with_commit(path, |fst| set_last_project_on_source(fst, project_index))
}

fn set_last_project_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
) -> Result<(), SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }
    let superblock = Superblock::read(source)?;
    let max_projects = validate_project_geometry(&superblock)?;
    let drive = DriveInfo::read(source)?;
    let Some(target) = drive
        .project_sectors(max_projects as u32)
        .nth(project_index - 1)
        .filter(|sector| *sector != 0)
    else {
        return Err(SectorError::InvalidMetadata(
            "project index is out of range",
        ));
    };
    if drive.last_project_sector == target {
        return Ok(());
    }
    let mut sector = [0u8; SECTOR_SIZE];
    source.read_sector(DRIVE_INFO_SECTOR, &mut sector)?;
    write_u32_be(&mut sector, DRIVE_LAST_PROJECT_OFFSET, target);
    finalize_metadata_block(&mut sector, DRIVE_INFO_SECTOR as u32)?;
    source.write_sector(DRIVE_INFO_SECTOR, &sector)
}

/// Remember a song as its project's default selection.
///
/// `project_index` and `song_index` are 1-based, matching the UI. This mirrors
/// C++ `hd24project::lastsongid`: the song's sector pointer is written to the
/// project info sector, the checksum is refreshed, and a commit is performed.
pub fn set_last_song(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
) -> Result<(), SectorError> {
    mutate_with_commit(path, |fst| {
        set_last_song_on_source(fst, project_index, song_index)
    })
}

fn set_last_song_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
) -> Result<(), SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if song_index == 0 {
        return Err(SectorError::InvalidMetadata("song index is one-based"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }
    let superblock = Superblock::read(source)?;
    let max_projects = validate_project_geometry(&superblock)?;
    let drive = DriveInfo::read(source)?;
    let Some(project_sector) = drive
        .project_sectors(max_projects as u32)
        .nth(project_index - 1)
        .filter(|sector| *sector != 0)
    else {
        return Err(SectorError::InvalidMetadata(
            "project index is out of range",
        ));
    };
    let max_songs = validate_song_geometry(&superblock)?;
    let project = ProjectInfo::read(source, project_sector)?;
    let Some(target) = project.song_sectors(max_songs as u32).nth(song_index - 1) else {
        return Err(SectorError::InvalidMetadata("song index is out of range"));
    };
    if project.last_song_sector == target {
        return Ok(());
    }
    let mut sector = [0u8; SECTOR_SIZE];
    source.read_sector(project_sector as u64, &mut sector)?;
    write_u32_be(&mut sector, PROJECT_LAST_SONG_OFFSET, target);
    finalize_metadata_block(&mut sector, project_sector)?;
    source.write_sector(project_sector as u64, &sector)
}

fn set_song_name_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
    name: &str,
) -> Result<(), SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if song_index == 0 {
        return Err(SectorError::InvalidMetadata("song index is one-based"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let superblock = Superblock::read(source)?;
    let drive = DriveInfo::read(source)?;
    let project_sector = drive
        .project_sectors(superblock.max_projects)
        .nth(project_index - 1)
        .filter(|sector| *sector != 0)
        .ok_or(SectorError::InvalidMetadata(
            "project index is out of range",
        ))?;
    let project = ProjectInfo::read(source, project_sector)?;
    let song_sector = project
        .song_sectors(superblock.max_songs_per_project)
        .nth(song_index - 1)
        .filter(|sector| *sector != 0)
        .ok_or(SectorError::InvalidMetadata("song index is out of range"))?;

    let mut buffer = [0u8; SONG_INFO_BYTES];
    source.read_sectors(song_sector as u64, &mut buffer)?;
    set_names(
        &mut buffer,
        SONG_LONG_NAME_OFFSET,
        SONG_SHORT_NAME_OFFSET,
        name,
    );
    finalize_metadata_block(&mut buffer, song_sector)?;
    source
        .write_sectors(song_sector as u64, &buffer)
        .map(|_| ())
}

/// Sort a project's songs by name, matching C++ `hd24project::sort()`.
///
/// `project_index` is 1-based. Only the song sector pointers are permuted;
/// song metadata and the last-song pointer are left untouched.
pub fn sort_project_songs(path: impl AsRef<Path>, project_index: usize) -> Result<(), SectorError> {
    mutate_with_commit(path, |fst| sort_project_songs_on_source(fst, project_index))
}

fn sort_project_songs_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
) -> Result<(), SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let superblock = Superblock::read(source)?;
    let drive = DriveInfo::read(source)?;
    let project_sector = drive
        .project_sectors(superblock.max_projects)
        .nth(project_index - 1)
        .filter(|sector| *sector != 0)
        .ok_or(SectorError::InvalidMetadata(
            "project index is out of range",
        ))?;

    let mut sector = [0u8; SECTOR_SIZE];
    source.read_sector(project_sector as u64, &mut sector)?;
    let project = ProjectInfo::parse(&sector);
    let count = project.song_count.min(MAX_SONGS_PER_PROJECT as u32) as usize;
    if count < 2 {
        return Ok(());
    }

    let mut entries = Vec::with_capacity(count);
    for song_sector in project.song_sectors.iter().take(count) {
        let name = if *song_sector == 0 {
            Vec::new()
        } else {
            let mut buffer = [0u8; SONG_INFO_BYTES];
            source.read_sectors(*song_sector as u64, &mut buffer)?;
            SongEntry::parse(&buffer).name().into_bytes()
        };
        entries.push((name, *song_sector));
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));

    for (index, (_, song_sector)) in entries.iter().enumerate() {
        write_u32_be(
            &mut sector,
            PROJECT_SONG_LIST_OFFSET + index * 4,
            *song_sector,
        );
    }
    finalize_metadata_block(&mut sector, project_sector)?;
    source.write_sector(project_sector as u64, &sector)
}

/// Create an empty project on a writable drive or drive image.
///
/// Returns the new project's 1-based index. The project metadata sector is
/// written before the drive info pointer, so an interrupted write never leaves
/// a live pointer to an unwritten project.
pub fn create_project(path: impl AsRef<Path>, name: &str) -> Result<usize, SectorError> {
    mutate_with_commit(path, |fst| create_project_on_source(fst, name))
}

fn create_project_on_source(
    source: &mut impl SectorSource,
    name: &str,
) -> Result<usize, SectorError> {
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let superblock = Superblock::read(source)?;
    let drive = DriveInfo::read(source)?;
    let max_projects = validate_project_geometry(&superblock)?;
    if drive.project_count as usize >= max_projects {
        return Err(SectorError::InvalidMetadata(
            "drive has no free project slots",
        ));
    }
    if superblock.sectors_per_project == 0 {
        return Err(SectorError::InvalidMetadata("sectors per project is zero"));
    }

    let slot = drive
        .project_sectors(max_projects as u32)
        .position(|sector| sector == 0)
        .ok_or(SectorError::InvalidMetadata(
            "drive has no free project slots",
        ))?;

    let mut used_sectors = vec![false; max_projects];
    for sector in drive.active_project_sectors(max_projects as u32) {
        let offset = sector
            .checked_sub(superblock.first_project_sector)
            .map(|offset| offset / superblock.sectors_per_project)
            .ok_or(SectorError::InvalidMetadata(
                "project sector is out of range",
            ))?;
        let Some(used) = used_sectors.get_mut(offset as usize) else {
            return Err(SectorError::InvalidMetadata(
                "project sector is out of range",
            ));
        };
        *used = true;
    }
    let sector_offset =
        used_sectors
            .iter()
            .position(|used| !used)
            .ok_or(SectorError::InvalidMetadata(
                "drive has no free project sectors",
            ))?;
    let new_sector = superblock
        .first_project_sector
        .checked_add(
            (sector_offset as u32)
                .checked_mul(superblock.sectors_per_project)
                .ok_or(SectorError::InvalidMetadata("project sector overflows"))?,
        )
        .ok_or(SectorError::InvalidMetadata("project sector overflows"))?;

    let mut project = [0u8; SECTOR_SIZE];
    set_names(&mut project, PROJECT_LONG_NAME_OFFSET, 0, name);
    finalize_metadata_block(&mut project, new_sector)?;
    source.write_sector(new_sector as u64, &project)?;

    let mut drive_sector = [0u8; SECTOR_SIZE];
    source.read_sector(DRIVE_INFO_SECTOR, &mut drive_sector)?;
    write_u32_be(
        &mut drive_sector,
        DRIVE_PROJECT_LIST_OFFSET + slot * 4,
        new_sector,
    );
    write_u32_be(&mut drive_sector, DRIVE_LAST_PROJECT_OFFSET, new_sector);
    write_u32_be(
        &mut drive_sector,
        DRIVE_PROJECT_COUNT_OFFSET,
        drive.project_count + 1,
    );
    finalize_metadata_block(&mut drive_sector, DRIVE_INFO_SECTOR as u32)?;
    source.write_sector(DRIVE_INFO_SECTOR, &drive_sector)?;

    Ok(slot + 1)
}

/// Delete an empty project from a writable drive or drive image.
///
/// `project_index` is 1-based, matching the UI. The drive must keep at least
/// one project, and the project must not contain songs. Removing songs is a
/// separate mutation so this operation cannot accidentally discard audio.
pub fn delete_project(path: impl AsRef<Path>, project_index: usize) -> Result<(), SectorError> {
    mutate_with_commit(path, |fst| delete_project_on_source(fst, project_index))
}

fn delete_project_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
) -> Result<(), SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let superblock = Superblock::read(source)?;
    let drive = DriveInfo::read(source)?;
    let max_projects = validate_project_geometry(&superblock)?;
    if drive.project_count <= 1 {
        return Err(SectorError::InvalidMetadata(
            "drive must contain at least one project",
        ));
    }
    if project_index > drive.project_count as usize || project_index > max_projects {
        return Err(SectorError::InvalidMetadata(
            "project index is out of range",
        ));
    }
    let project_sector = drive
        .project_sectors(max_projects as u32)
        .nth(project_index - 1)
        .filter(|sector| *sector != 0)
        .ok_or(SectorError::InvalidMetadata(
            "project index is out of range",
        ))?;
    let project = ProjectInfo::read(source, project_sector)?;
    if project.song_count > 0
        || project
            .active_song_sectors(superblock.max_songs_per_project)
            .next()
            .is_some()
    {
        return Err(SectorError::InvalidMetadata("project still contains songs"));
    }

    let mut drive_sector = [0u8; SECTOR_SIZE];
    source.read_sector(DRIVE_INFO_SECTOR, &mut drive_sector)?;
    for slot in project_index - 1..max_projects - 1 {
        let next = read_u32_be(&drive_sector, DRIVE_PROJECT_LIST_OFFSET + (slot + 1) * 4);
        write_u32_be(
            &mut drive_sector,
            DRIVE_PROJECT_LIST_OFFSET + slot * 4,
            next,
        );
    }
    write_u32_be(
        &mut drive_sector,
        DRIVE_PROJECT_LIST_OFFSET + (max_projects - 1) * 4,
        0,
    );
    let last_project = (0..max_projects)
        .map(|slot| read_u32_be(&drive_sector, DRIVE_PROJECT_LIST_OFFSET + slot * 4))
        .find(|sector| *sector != 0)
        .unwrap_or(0);
    write_u32_be(&mut drive_sector, DRIVE_LAST_PROJECT_OFFSET, last_project);
    write_u32_be(
        &mut drive_sector,
        DRIVE_PROJECT_COUNT_OFFSET,
        drive.project_count - 1,
    );
    finalize_metadata_block(&mut drive_sector, DRIVE_INFO_SECTOR as u32)?;
    source.write_sector(DRIVE_INFO_SECTOR, &drive_sector)?;

    Ok(())
}

/// Create an empty song in a writable drive or drive image.
///
/// `project_index` is 1-based, matching the UI. The song is created without
/// allocated audio; recording and lengthening are separate operations. Returns
/// the new song's 1-based index within the project.
pub fn create_song(
    path: impl AsRef<Path>,
    project_index: usize,
    name: &str,
    sample_rate: u32,
    logical_tracks: u32,
) -> Result<usize, SectorError> {
    mutate_with_commit(path, |fst| {
        create_song_on_source(fst, project_index, name, sample_rate, logical_tracks)
    })
}

fn create_song_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    name: &str,
    sample_rate: u32,
    logical_tracks: u32,
) -> Result<usize, SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let superblock = Superblock::read(source)?;
    let drive = DriveInfo::read(source)?;
    let max_projects = validate_project_geometry(&superblock)?;
    if project_index > drive.project_count as usize || project_index > max_projects {
        return Err(SectorError::InvalidMetadata(
            "project index is out of range",
        ));
    }
    let project_sector = drive
        .project_sectors(max_projects as u32)
        .nth(project_index - 1)
        .filter(|sector| *sector != 0)
        .ok_or(SectorError::InvalidMetadata(
            "project index is out of range",
        ))?;
    let max_songs = validate_song_geometry(&superblock)?;
    let mut project_buffer = [0u8; SECTOR_SIZE];
    source.read_sector(project_sector as u64, &mut project_buffer)?;
    let project = ProjectInfo::parse(&project_buffer);
    if project.song_count >= max_songs as u32 {
        return Err(SectorError::InvalidMetadata(
            "project has no free song slots",
        ));
    }
    let slot = project
        .song_sectors(max_songs as u32)
        .position(|sector| sector == 0)
        .ok_or(SectorError::InvalidMetadata(
            "project has no free song slots",
        ))?;

    let total_entries = max_projects
        .checked_mul(max_songs)
        .ok_or(SectorError::InvalidMetadata("song entry count overflows"))?;
    let mut usage = BitTable::read(
        source,
        superblock.song_usage_start_sector,
        superblock.song_usage_sectors,
    )?;
    let entry = (0..total_entries)
        .find(|index| usage.get(*index) == Some(false))
        .ok_or(SectorError::InvalidMetadata(
            "drive has no free song entries",
        ))?;
    let song_sector = superblock
        .first_song_sector
        .checked_add(
            (entry as u32)
                .checked_mul(superblock.sectors_per_song)
                .ok_or(SectorError::InvalidMetadata("song sector overflows"))?,
        )
        .ok_or(SectorError::InvalidMetadata("song sector overflows"))?;

    let metadata = build_empty_song(name, sample_rate, logical_tracks)?;
    let entry_bytes = superblock.song_entry_sectors as usize * SECTOR_SIZE;
    let alloc_bytes = superblock.song_alloc_sectors as usize * SECTOR_SIZE;
    if entry_bytes != SONG_INFO_BYTES || alloc_bytes == 0 {
        return Err(SectorError::InvalidMetadata(
            "unsupported song metadata geometry",
        ));
    }
    let mut song_block = vec![0u8; entry_bytes + alloc_bytes];
    song_block[..SONG_INFO_BYTES].copy_from_slice(&metadata);
    finalize_metadata_block(&mut song_block[..entry_bytes], song_sector)?;
    let alloc_sector = song_sector
        .checked_add(superblock.song_entry_sectors)
        .ok_or(SectorError::InvalidMetadata("allocation sector overflows"))?;
    finalize_metadata_block(&mut song_block[entry_bytes..], alloc_sector)?;
    source.write_sectors(song_sector as u64, &song_block)?;

    if usage.set(entry, true).is_none() {
        return Err(SectorError::InvalidMetadata("song usage entry is missing"));
    }
    let mut usage_bytes = usage.as_bytes().to_vec();
    finalize_metadata_block(&mut usage_bytes, superblock.song_usage_start_sector)?;
    source.write_sectors(superblock.song_usage_start_sector as u64, &usage_bytes)?;

    write_u32_be(
        &mut project_buffer,
        PROJECT_SONG_LIST_OFFSET + slot * 4,
        song_sector,
    );
    write_u32_be(&mut project_buffer, PROJECT_LAST_SONG_OFFSET, song_sector);
    write_u32_be(
        &mut project_buffer,
        PROJECT_SONG_COUNT_OFFSET,
        project.song_count + 1,
    );
    finalize_metadata_block(&mut project_buffer, project_sector)?;
    source.write_sector(project_sector as u64, &project_buffer)?;
    write_song_count(source, &usage, total_entries)?;

    Ok(slot + 1)
}

/// Lengthen a song, allocating and optionally silencing new audio clusters.
///
/// `project_index` and `song_index` are 1-based, matching the UI. `wamples` is
/// the new song length in wide samples: at high sample rates one wample is an
/// interlaced pair of samples from two physical tracks. Shrinking is rejected;
/// use explicit deallocation for that. When `silence_new` is false the returned
/// length is rounded up to the allocated block boundary, matching the C++
/// live-recovery behaviour.
pub fn set_song_length(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    wamples: u32,
    silence_new: bool,
) -> Result<u32, SectorError> {
    mutate_with_commit(path, |fst| {
        set_song_length_on_source(fst, project_index, song_index, wamples, silence_new)
    })
}

/// Lengthen a song on an already-opened, writable sector source.
///
/// The caller must supply the word-swapped FST view. This is used by recovery
/// workflows that redirect writes into a header overlay.
pub fn set_song_length_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
    wamples: u32,
    silence_new: bool,
) -> Result<u32, SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if song_index == 0 {
        return Err(SectorError::InvalidMetadata("song index is one-based"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let mut song = locate_song(source, project_index, song_index)?;
    if song.song.is_write_protected() {
        return Err(SectorError::InvalidMetadata("song is write protected"));
    }
    if wamples == 0 {
        if song.song.wamples == 0 && song.song.audio_blocks == 0 && song.allocation.is_empty() {
            return Ok(0);
        }
        return Err(SectorError::InvalidMetadata(
            "song shrinking is not supported",
        ));
    }
    if wamples < song.song.wamples {
        return Err(SectorError::InvalidMetadata(
            "song shrinking is not supported",
        ));
    }

    let required = song
        .song
        .required_audio_blocks(wamples, song.superblock.audio_block_sectors)?;
    let allocated = u32::try_from(song.allocation.total_audio_blocks())
        .map_err(|_| SectorError::InvalidMetadata("song allocation count overflows"))?;
    if allocated > required {
        return Err(SectorError::InvalidMetadata(
            "song allocation exceeds requested length",
        ));
    }
    if wamples == song.song.wamples && allocated == required {
        return Ok(song.song.wamples);
    }

    let plan = if allocated == required {
        AllocationPlan::empty()
    } else {
        plan_allocation(source, &song, required - allocated)?
    };

    if silence_new {
        silence_clusters(source, &song.superblock, &plan.clusters)?;
    }
    if !plan.clusters.is_empty() {
        write_drive_usage(source, &song.superblock, &plan.usage)?;
        write_allocation_table(source, &mut song, &plan.runs)?;
    }

    let blocks_after = allocated
        .checked_add(plan.blocks_added)
        .ok_or(SectorError::InvalidMetadata("audio block count overflows"))?;
    if blocks_after > MAX_AUDIO_BLOCKS {
        return Err(SectorError::InvalidMetadata(
            "song requires more than the maximum supported audio blocks",
        ));
    }
    let actual = actual_wamples(
        &song.song,
        &song.superblock,
        blocks_after,
        wamples,
        silence_new,
    )?;
    write_song_metadata(source, &mut song, blocks_after, actual, &[])?;
    Ok(actual)
}

/// Reset a target song and allocate fresh blocks for a verbatim copy.
///
/// Every cluster in the song's existing allocation is freed, the allocation
/// table is cleared and new clusters are allocated for `wamples`. Existing
/// audio is discarded, so callers must confirm the reset first. The operation
/// is used by song-to-song copies, where audio blocks are then written
/// verbatim into the song's newly allocated block sectors.
pub(crate) fn prepare_song_for_copy(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    wamples: u32,
) -> Result<(), SectorError> {
    mutate_with_commit(path, |fst| {
        prepare_song_for_copy_on_source(fst, project_index, song_index, wamples)
    })
}

fn prepare_song_for_copy_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
    wamples: u32,
) -> Result<(), SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if song_index == 0 {
        return Err(SectorError::InvalidMetadata("song index is one-based"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let mut song = locate_song(source, project_index, song_index)?;
    if song.song.is_write_protected() {
        return Err(SectorError::InvalidMetadata("song is write protected"));
    }

    let cluster_count = song.superblock.cluster_count();
    let mut usage = BitTable::read(
        source,
        song.superblock.drive_usage_start_sector,
        song.superblock.drive_usage_sectors,
    )?;
    if usage.checksum() != 0 {
        return Err(SectorError::InvalidMetadata(
            "drive usage checksum is invalid",
        ));
    }

    let mut freed = false;
    for entry in song.allocation.entries() {
        for cluster in allocation_cluster_range(entry, &song.superblock, cluster_count)? {
            if usage.set(cluster as usize, false).is_none() {
                return Err(SectorError::InvalidMetadata("drive usage entry is missing"));
            }
            freed = true;
        }
    }
    if freed {
        write_drive_usage(source, &song.superblock, &usage)?;
    }

    song.allocation_buffer.fill(0);
    song.allocation = FileAllocationTable::parse(&song.allocation_buffer);

    let required = song
        .song
        .required_audio_blocks(wamples, song.superblock.audio_block_sectors)?;
    let plan = if required == 0 {
        AllocationPlan::empty()
    } else {
        plan_allocation(source, &song, required)?
    };
    if plan.blocks_added > MAX_AUDIO_BLOCKS {
        return Err(SectorError::InvalidMetadata(
            "song requires more than the maximum supported audio blocks",
        ));
    }

    if plan.runs.is_empty() {
        write_allocation_table(source, &mut song, &[])?;
    } else {
        write_drive_usage(source, &song.superblock, &plan.usage)?;
        write_allocation_table(source, &mut song, &plan.runs)?;
    }
    write_song_metadata(source, &mut song, plan.blocks_added, wamples, &[])?;
    Ok(())
}

/// Result of applying a recording's deferred admin mirrors at stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingCommitResult {
    pub final_wamples: u32,
    pub used_clusters: Vec<u32>,
    pub released_clusters: Vec<u32>,
}

/// Writable metadata and sector source used to build a provisional take view.
pub struct RecordingTarget {
    pub superblock: Superblock,
    pub song: SongEntry,
    pub allocation: FileAllocationTable,
    pub source: WordSwapSource<Box<dyn SectorSource>>,
    pub first_pass: bool,
}

/// Open writable metadata for a take without changing the on-disk FST.
pub fn open_recording_target(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
) -> Result<RecordingTarget, SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if song_index == 0 {
        return Err(SectorError::InvalidMetadata("song index is one-based"));
    }
    let source = open_sector_source(path, OpenMode::ReadWrite)?;
    let mut fst = WordSwapSource::new(source);
    let song = locate_song(&mut fst, project_index, song_index)?;
    if song.song.is_write_protected() {
        return Err(SectorError::InvalidMetadata("song is write protected"));
    }
    let first_pass = song.song.wamples == 0 && song.allocation.is_empty();
    Ok(RecordingTarget {
        superblock: song.superblock,
        song: song.song,
        allocation: song.allocation,
        source: fst,
        first_pass,
    })
}

/// Build contiguous allocation runs for already-reserved recording clusters.
pub fn allocation_runs_for_clusters(
    clusters: &[u32],
    superblock: &Superblock,
) -> Result<Vec<FileAllocationEntry>, SectorError> {
    allocation_runs(clusters, superblock)
}

/// Reserve all free audio clusters for an in-progress take.
pub fn plan_all_free_recording_clusters(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
) -> Result<Vec<u32>, SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if song_index == 0 {
        return Err(SectorError::InvalidMetadata("song index is one-based"));
    }
    let path = path.as_ref();
    let source = open_sector_source(path, OpenMode::ReadOnly)?;
    let mut fst = WordSwapSource::new(source);
    let song = locate_song(&mut fst, project_index, song_index)?;
    if song.song.is_write_protected() {
        return Err(SectorError::InvalidMetadata("song is write protected"));
    }
    let usage = BitTable::read(
        &mut fst,
        song.superblock.drive_usage_start_sector,
        song.superblock.drive_usage_sectors,
    )?;
    if usage.checksum() != 0 {
        return Err(SectorError::InvalidMetadata(
            "drive usage checksum is invalid",
        ));
    }
    let reserved = recording_reservations();
    let excluded = reserved
        .iter()
        .filter(|(reserved_path, _)| reserved_path.as_path() == path)
        .map(|(_, cluster)| *cluster)
        .collect::<BTreeSet<_>>();
    let clusters = (0..song.superblock.cluster_count())
        .filter(|cluster| usage.get(*cluster as usize) == Some(false))
        .filter(|cluster| !excluded.contains(cluster))
        .collect::<Vec<_>>();
    drop(reserved);
    reserve_clusters_for_path(path, clusters)
}

fn reserve_clusters_for_path(path: &Path, clusters: Vec<u32>) -> Result<Vec<u32>, SectorError> {
    let mut reserved = recording_reservations();
    for cluster in &clusters {
        if !reserved.insert((path.to_path_buf(), *cluster)) {
            return Err(SectorError::InvalidMetadata(
                "recording cluster was reserved twice",
            ));
        }
    }
    Ok(clusters)
}

/// Reserve audio clusters for an in-progress take without changing on-disk metadata.
pub fn plan_recording_clusters(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    wamples: u32,
) -> Result<Vec<u32>, SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if song_index == 0 {
        return Err(SectorError::InvalidMetadata("song index is one-based"));
    }
    let path = path.as_ref();
    let source = open_sector_source(path, OpenMode::ReadOnly)?;
    let mut fst = WordSwapSource::new(source);
    let song = locate_song(&mut fst, project_index, song_index)?;
    if song.song.is_write_protected() {
        return Err(SectorError::InvalidMetadata("song is write protected"));
    }
    if wamples == 0 {
        return Ok(Vec::new());
    }
    let required = song
        .song
        .required_audio_blocks(wamples, song.superblock.audio_block_sectors)?;
    let allocated = u32::try_from(song.allocation.total_audio_blocks())
        .map_err(|_| SectorError::InvalidMetadata("song allocation count overflows"))?;
    if required <= allocated {
        return Ok(Vec::new());
    }
    let blocks_per_cluster = song.superblock.audio_blocks_per_cluster;
    if blocks_per_cluster == 0 {
        return Err(SectorError::InvalidMetadata(
            "audio blocks per cluster is zero",
        ));
    }
    let needed = (required - allocated).div_ceil(blocks_per_cluster);
    let mut usage = BitTable::read(
        &mut fst,
        song.superblock.drive_usage_start_sector,
        song.superblock.drive_usage_sectors,
    )?;
    if usage.checksum() != 0 {
        return Err(SectorError::InvalidMetadata(
            "drive usage checksum is invalid",
        ));
    }
    let reserved = recording_reservations();
    let excluded = reserved
        .iter()
        .filter(|(reserved_path, _)| reserved_path.as_path() == path)
        .map(|(_, cluster)| *cluster)
        .collect::<BTreeSet<_>>();
    let clusters = allocate_clusters_excluding(
        &mut usage,
        song.superblock.cluster_count(),
        needed,
        &excluded,
    )?;
    drop(reserved);
    reserve_clusters_for_path(path, clusters)
}

/// Release cluster reservations after a cancelled or failed take.
pub fn release_recording_clusters(path: impl AsRef<Path>, clusters: &[u32]) {
    let path = path.as_ref();
    let mut reserved = recording_reservations();
    for cluster in clusters {
        reserved.remove(&(path.to_path_buf(), *cluster));
    }
}

/// Apply the RAM recording mirrors to disk and mirror the changed metadata blocks.
pub fn commit_recording(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    first_pass: bool,
    final_wamples: u32,
    reserved_clusters: &[u32],
) -> Result<RecordingCommitResult, SectorError> {
    commit_recording_with_locate_edits(
        path,
        project_index,
        song_index,
        first_pass,
        final_wamples,
        reserved_clusters,
        &[],
    )
}

pub fn commit_recording_with_locate_edits(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    first_pass: bool,
    final_wamples: u32,
    reserved_clusters: &[u32],
    locate_edits: &[LocateEdit],
) -> Result<RecordingCommitResult, SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if song_index == 0 {
        return Err(SectorError::InvalidMetadata("song index is one-based"));
    }
    let path = path.as_ref();
    let mut clusters = reserved_clusters.to_vec();
    clusters.sort_unstable();
    clusters.dedup();
    let result = mutate_with_commit(path, |fst| {
        commit_recording_on_source(
            fst,
            project_index,
            song_index,
            first_pass,
            final_wamples,
            &clusters,
            locate_edits,
        )
    })?;
    release_recording_clusters(path, &clusters);
    Ok(result)
}

fn recording_cluster_allocation(
    song: &WritableSong,
    _first_pass: bool,
    final_wamples: u32,
    reserved_clusters: &[u32],
) -> Result<(u32, u32, Vec<u32>, Vec<u32>), SectorError> {
    let target_wamples = song.song.wamples.max(final_wamples);
    let blocks_per_cluster = song.superblock.audio_blocks_per_cluster;
    if blocks_per_cluster == 0 {
        return Err(SectorError::InvalidMetadata(
            "audio blocks per cluster is zero",
        ));
    }
    let required = if target_wamples == 0 {
        0
    } else {
        song.song
            .required_audio_blocks(target_wamples, song.superblock.audio_block_sectors)?
    };
    let allocated = u32::try_from(song.allocation.total_audio_blocks())
        .map_err(|_| SectorError::InvalidMetadata("song allocation count overflows"))?;
    let needed = required
        .div_ceil(blocks_per_cluster)
        .saturating_sub(allocated.div_ceil(blocks_per_cluster));
    let used = reserved_clusters
        .iter()
        .copied()
        .take(needed as usize)
        .collect::<Vec<_>>();
    let released = reserved_clusters
        .iter()
        .copied()
        .skip(used.len())
        .collect::<Vec<_>>();
    Ok((target_wamples, allocated, used, released))
}

fn mark_recording_usage(
    usage: &mut BitTable,
    used: &[u32],
    released: &[u32],
) -> Result<(), SectorError> {
    for cluster in used {
        let index = usize::try_from(*cluster)
            .map_err(|_| SectorError::InvalidMetadata("cluster index overflows"))?;
        match usage.get(index) {
            Some(false) => {
                usage.set(index, true).ok_or(SectorError::InvalidMetadata(
                    "cluster index is out of range",
                ))?;
            }
            Some(true) => {
                return Err(SectorError::InvalidMetadata(
                    "recording cluster is already allocated",
                ));
            }
            None => {
                return Err(SectorError::InvalidMetadata(
                    "cluster index is out of range",
                ));
            }
        }
    }
    for cluster in released {
        let index = usize::try_from(*cluster)
            .map_err(|_| SectorError::InvalidMetadata("cluster index overflows"))?;
        usage.set(index, false);
    }
    Ok(())
}

fn commit_recording_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
    first_pass: bool,
    final_wamples: u32,
    reserved_clusters: &[u32],
    locate_edits: &[LocateEdit],
) -> Result<RecordingCommitResult, SectorError> {
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }
    let mut song = locate_song(source, project_index, song_index)?;
    if song.song.is_write_protected() {
        return Err(SectorError::InvalidMetadata("song is write protected"));
    }
    let (target_wamples, allocated, used, released) =
        recording_cluster_allocation(&song, first_pass, final_wamples, reserved_clusters)?;
    let mut usage = BitTable::read(
        source,
        song.superblock.drive_usage_start_sector,
        song.superblock.drive_usage_sectors,
    )?;
    if usage.checksum() != 0 {
        return Err(SectorError::InvalidMetadata(
            "drive usage checksum is invalid",
        ));
    }
    mark_recording_usage(&mut usage, &used, &released)?;
    let runs = allocation_runs(&used, &song.superblock)?;
    let entries = song.allocation.len().checked_add(runs.len());
    match entries {
        Some(len) if len <= song.allocation.capacity() => {}
        _ => {
            return Err(SectorError::InvalidMetadata(
                "song allocation table is full",
            ));
        }
    }
    if !runs.is_empty() {
        write_allocation_table(source, &mut song, &runs)?;
    }
    let added_blocks = u32::try_from(used.len())
        .unwrap_or(u32::MAX)
        .saturating_mul(song.superblock.audio_blocks_per_cluster);
    let blocks_after = allocated
        .checked_add(added_blocks)
        .ok_or(SectorError::InvalidMetadata("audio block count overflows"))?;
    let actual = actual_wamples(
        &song.song,
        &song.superblock,
        blocks_after,
        target_wamples,
        false,
    )?;
    write_drive_usage(source, &song.superblock, &usage)?;
    write_song_metadata(source, &mut song, blocks_after, actual, locate_edits)?;
    Ok(RecordingCommitResult {
        final_wamples: actual,
        used_clusters: used,
        released_clusters: released,
    })
}

/// Find audio clusters marked used on disk but not referenced by any song.
///
/// This is the Rust equivalent of C++ `hd24fs::findorphanclusters`. It is
/// read-only and also works on header overlays; clusters are returned in
/// ascending order so runs can be appended directly to an allocation table.
pub fn find_orphan_clusters(path: impl AsRef<Path>) -> Result<Vec<u32>, SectorError> {
    let source = open_sector_source(path, OpenMode::ReadOnly)?;
    let mut fst = WordSwapSource::new(source);
    find_orphan_clusters_on_source(&mut fst)
}

/// Find orphan clusters on an already-opened, word-swapped FST source.
pub fn find_orphan_clusters_on_source(
    source: &mut impl SectorSource,
) -> Result<Vec<u32>, SectorError> {
    let superblock = Superblock::read(source)?;
    let cluster_count = superblock.cluster_count();
    let usage = superblock.read_drive_usage(source)?;
    if !usage.checksum_valid() {
        return Err(SectorError::InvalidMetadata(
            "drive usage checksum is invalid",
        ));
    }
    let claimed = claimed_clusters(source, &superblock, cluster_count)?;
    Ok((0..cluster_count)
        .filter(|cluster| usage.is_cluster_used(*cluster) && !claimed[*cluster as usize])
        .collect())
}

fn claimed_clusters(
    source: &mut impl SectorSource,
    superblock: &Superblock,
    cluster_count: u32,
) -> Result<Vec<bool>, SectorError> {
    let mut claimed = vec![
        false;
        usize::try_from(cluster_count).map_err(|_| {
            SectorError::InvalidMetadata("cluster count overflows")
        })?
    ];
    let drive = DriveInfo::read(source)?;
    for project_sector in drive.active_project_sectors(superblock.max_projects) {
        let project = ProjectInfo::read(source, project_sector)?;
        for song_sector in project.active_song_sectors(superblock.max_songs_per_project) {
            let allocation = superblock.read_file_allocation(source, song_sector)?;
            for entry in allocation.entries() {
                mark_allocation_clusters(entry, superblock, cluster_count, &mut claimed)?;
            }
        }
    }
    Ok(claimed)
}

fn allocation_cluster_range(
    entry: &FileAllocationEntry,
    superblock: &Superblock,
    cluster_count: u32,
) -> Result<std::ops::Range<u32>, SectorError> {
    if entry.audio_blocks == 0 {
        return Ok(0..0);
    }
    if entry.start_sector < superblock.data_area_sector {
        return Err(SectorError::InvalidMetadata(
            "allocation sector precedes the audio data area",
        ));
    }
    let cluster_size = superblock.cluster_size_sectors();
    let offset = u64::from(entry.start_sector - superblock.data_area_sector);
    if offset % cluster_size != 0 {
        return Err(SectorError::InvalidMetadata(
            "allocation start is not cluster aligned",
        ));
    }
    let first = u32::try_from(offset / cluster_size)
        .map_err(|_| SectorError::InvalidMetadata("allocation cluster overflows"))?;
    let count = entry
        .audio_blocks
        .div_ceil(superblock.audio_blocks_per_cluster);
    let end = first
        .checked_add(count)
        .ok_or(SectorError::InvalidMetadata("allocation cluster overflows"))?;
    if end > cluster_count {
        return Err(SectorError::InvalidMetadata(
            "allocation points outside the audio data area",
        ));
    }
    Ok(first..end)
}

fn mark_allocation_clusters(
    entry: &FileAllocationEntry,
    superblock: &Superblock,
    cluster_count: u32,
    claimed: &mut [bool],
) -> Result<(), SectorError> {
    for cluster in allocation_cluster_range(entry, superblock, cluster_count)? {
        claimed[cluster as usize] = true;
    }
    Ok(())
}

/// Append orphan clusters to a song, reconstructing an interrupted allocation.
///
/// `project_index` and `song_index` are 1-based, matching the UI. This mirrors
/// C++ `hd24song::appendorphanclusters`: the clusters are already marked used,
/// so only the selected song's allocation table, audio block count and length
/// change. No audio is silenced and cluster usage/free counts are untouched.
pub fn recover_orphan_clusters(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
) -> Result<u32, SectorError> {
    mutate_with_commit(path, |fst| {
        recover_orphan_clusters_on_source(fst, project_index, song_index)
    })
}

/// Append orphan clusters on an already-opened, writable word-swapped source.
pub fn recover_orphan_clusters_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
) -> Result<u32, SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if song_index == 0 {
        return Err(SectorError::InvalidMetadata("song index is one-based"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let mut song = locate_song(source, project_index, song_index)?;
    if song.song.is_write_protected() {
        return Err(SectorError::InvalidMetadata("song is write protected"));
    }
    let orphans = find_orphan_clusters_on_source(source)?;
    if orphans.is_empty() {
        return Ok(0);
    }

    let runs = allocation_runs(&orphans, &song.superblock)?;
    let entries =
        song.allocation
            .len()
            .checked_add(runs.len())
            .ok_or(SectorError::InvalidMetadata(
                "allocation entry count overflows",
            ))?;
    if entries > song.allocation.capacity() {
        return Err(SectorError::InvalidMetadata(
            "song allocation table is full",
        ));
    }
    let added_blocks = u32::try_from(orphans.len())
        .ok()
        .and_then(|count| count.checked_mul(song.superblock.audio_blocks_per_cluster))
        .ok_or(SectorError::InvalidMetadata("audio block count overflows"))?;
    let blocks_after = song
        .song
        .audio_blocks
        .checked_add(added_blocks)
        .ok_or(SectorError::InvalidMetadata("audio block count overflows"))?;
    if blocks_after > MAX_AUDIO_BLOCKS {
        return Err(SectorError::InvalidMetadata(
            "song requires more than the maximum supported audio blocks",
        ));
    }
    let wamples = actual_wamples(
        &song.song,
        &song.superblock,
        blocks_after,
        song.song.wamples,
        false,
    )?;
    write_allocation_table(source, &mut song, &runs)?;
    write_song_metadata(source, &mut song, blocks_after, wamples, &[])?;
    u32::try_from(orphans.len())
        .map_err(|_| SectorError::InvalidMetadata("orphan cluster count overflows"))
}

pub(crate) struct WritableSong {
    pub(crate) superblock: Superblock,
    pub(crate) song_sector: u32,
    pub(crate) allocation_sector: u32,
    pub(crate) song: SongEntry,
    pub(crate) allocation: crate::fst::FileAllocationTable,
    pub(crate) song_buffer: [u8; SONG_INFO_BYTES],
    pub(crate) allocation_buffer: Vec<u8>,
}

struct AllocationPlan {
    usage: BitTable,
    clusters: Vec<u32>,
    runs: Vec<FileAllocationEntry>,
    blocks_added: u32,
}

impl AllocationPlan {
    fn empty() -> Self {
        Self {
            usage: BitTable::from_bytes(Vec::new()),
            clusters: Vec::new(),
            runs: Vec::new(),
            blocks_added: 0,
        }
    }
}

pub(crate) fn locate_song(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
) -> Result<WritableSong, SectorError> {
    let superblock = Superblock::read(source)?;
    let drive = DriveInfo::read(source)?;
    let max_projects = validate_project_geometry(&superblock)?;
    if project_index > drive.project_count as usize || project_index > max_projects {
        return Err(SectorError::InvalidMetadata(
            "project index is out of range",
        ));
    }
    let project_sector = drive
        .project_sectors(max_projects as u32)
        .nth(project_index - 1)
        .filter(|sector| *sector != 0)
        .ok_or(SectorError::InvalidMetadata(
            "project index is out of range",
        ))?;
    let max_songs = validate_song_geometry(&superblock)?;
    let project = ProjectInfo::read(source, project_sector)?;
    if song_index > project.song_count as usize || song_index > max_songs {
        return Err(SectorError::InvalidMetadata("song index is out of range"));
    }
    let song_sector = project
        .song_sectors(max_songs as u32)
        .nth(song_index - 1)
        .filter(|sector| *sector != 0)
        .ok_or(SectorError::InvalidMetadata("song index is out of range"))?;
    let allocation_sector = song_sector
        .checked_add(superblock.song_entry_sectors)
        .ok_or(SectorError::InvalidMetadata("allocation sector overflows"))?;

    let entry_bytes = usize::try_from(superblock.song_entry_sectors)
        .ok()
        .and_then(|sectors| sectors.checked_mul(SECTOR_SIZE))
        .ok_or(SectorError::InvalidMetadata("song entry size overflows"))?;
    let alloc_bytes = usize::try_from(superblock.song_alloc_sectors)
        .ok()
        .and_then(|sectors| sectors.checked_mul(SECTOR_SIZE))
        .ok_or(SectorError::InvalidMetadata(
            "allocation table size overflows",
        ))?;
    if entry_bytes != SONG_INFO_BYTES || alloc_bytes == 0 || !alloc_bytes.is_multiple_of(8) {
        return Err(SectorError::InvalidMetadata(
            "unsupported song metadata geometry",
        ));
    }

    let mut song_buffer = [0u8; SONG_INFO_BYTES];
    source.read_sectors(song_sector as u64, &mut song_buffer)?;
    let mut allocation_buffer = vec![0u8; alloc_bytes];
    source.read_sectors(allocation_sector as u64, &mut allocation_buffer)?;

    Ok(WritableSong {
        superblock,
        song_sector,
        allocation_sector,
        song: SongEntry::parse(&song_buffer),
        allocation: crate::fst::FileAllocationTable::parse(&allocation_buffer),
        song_buffer,
        allocation_buffer,
    })
}

fn plan_allocation(
    source: &mut impl SectorSource,
    song: &WritableSong,
    needed_blocks: u32,
) -> Result<AllocationPlan, SectorError> {
    let blocks_per_cluster = song.superblock.audio_blocks_per_cluster;
    let cluster_count = song.superblock.cluster_count();
    if cluster_count == 0 {
        return Err(SectorError::InvalidMetadata("drive has no audio clusters"));
    }
    let clusters_needed = needed_blocks.div_ceil(blocks_per_cluster);
    let usage = BitTable::read(
        source,
        song.superblock.drive_usage_start_sector,
        song.superblock.drive_usage_sectors,
    )?;
    if usage.checksum() != 0 {
        return Err(SectorError::InvalidMetadata(
            "drive usage checksum is invalid",
        ));
    }
    let free = (0..cluster_count)
        .filter(|cluster| usage.get(*cluster as usize) == Some(false))
        .count();
    if free < clusters_needed as usize {
        return Err(SectorError::InvalidMetadata(
            "drive has no free audio clusters",
        ));
    }

    let mut usage = usage;
    let clusters = allocate_clusters(&mut usage, cluster_count, clusters_needed)?;
    let runs = allocation_runs(&clusters, &song.superblock)?;
    let used_entries = song.allocation.len().checked_add(runs.len());
    match used_entries {
        Some(len) if len <= song.allocation.capacity() => {}
        _ => {
            return Err(SectorError::InvalidMetadata(
                "song allocation table is full",
            ));
        }
    }
    let blocks_added = clusters_needed
        .checked_mul(blocks_per_cluster)
        .ok_or(SectorError::InvalidMetadata("audio block count overflows"))?;
    Ok(AllocationPlan {
        usage,
        clusters,
        runs,
        blocks_added,
    })
}

fn allocate_clusters(
    usage: &mut BitTable,
    cluster_count: u32,
    needed: u32,
) -> Result<Vec<u32>, SectorError> {
    allocate_clusters_excluding(usage, cluster_count, needed, &BTreeSet::new())
}

fn allocate_clusters_excluding(
    usage: &mut BitTable,
    cluster_count: u32,
    needed: u32,
    excluded: &BTreeSet<u32>,
) -> Result<Vec<u32>, SectorError> {
    let mut clusters = Vec::with_capacity(needed as usize);
    let mut cluster = 0u32;
    let mut wrapped = false;
    while clusters.len() < needed as usize {
        if cluster >= cluster_count {
            if wrapped {
                return Err(SectorError::InvalidMetadata(
                    "drive has no free audio clusters",
                ));
            }
            wrapped = true;
            cluster = 0;
            continue;
        }
        let index = cluster as usize;
        if !excluded.contains(&cluster)
            && usage.get(index) == Some(false)
            && usage.set(index, true) == Some(false)
        {
            clusters.push(cluster);
        }
        cluster += 1;
    }
    Ok(clusters)
}

fn allocation_runs(
    clusters: &[u32],
    superblock: &Superblock,
) -> Result<Vec<FileAllocationEntry>, SectorError> {
    let mut runs = Vec::new();
    let Some(&first) = clusters.first() else {
        return Ok(runs);
    };
    let mut start = first;
    let mut previous = first;
    let mut length = 1u32;
    for &cluster in clusters.iter().skip(1) {
        if cluster == previous + 1 {
            length += 1;
        } else {
            push_allocation_run(&mut runs, start, length, superblock)?;
            start = cluster;
            length = 1;
        }
        previous = cluster;
    }
    push_allocation_run(&mut runs, start, length, superblock)?;
    Ok(runs)
}

fn push_allocation_run(
    runs: &mut Vec<FileAllocationEntry>,
    start_cluster: u32,
    cluster_length: u32,
    superblock: &Superblock,
) -> Result<(), SectorError> {
    let offset = u64::from(start_cluster)
        .checked_mul(superblock.cluster_size_sectors())
        .ok_or(SectorError::InvalidMetadata(
            "cluster sector offset overflows",
        ))?;
    let start_sector = u64::from(superblock.data_area_sector)
        .checked_add(offset)
        .ok_or(SectorError::InvalidMetadata("cluster sector overflows"))?;
    let start_sector = u32::try_from(start_sector)
        .map_err(|_| SectorError::InvalidMetadata("cluster sector is out of range"))?;
    let audio_blocks = cluster_length
        .checked_mul(superblock.audio_blocks_per_cluster)
        .ok_or(SectorError::InvalidMetadata("audio block count overflows"))?;
    runs.push(FileAllocationEntry {
        start_sector,
        audio_blocks,
    });
    Ok(())
}

fn silence_clusters(
    source: &mut impl SectorSource,
    superblock: &Superblock,
    clusters: &[u32],
) -> Result<(), SectorError> {
    let cluster_size = superblock.cluster_size_sectors();
    if cluster_size == 0 {
        return Err(SectorError::InvalidMetadata("cluster size is zero"));
    }
    let silence = vec![0u8; SECTOR_SIZE * 128];
    let chunk = (silence.len() / SECTOR_SIZE) as u64;
    for &cluster in clusters {
        let offset =
            u64::from(cluster)
                .checked_mul(cluster_size)
                .ok_or(SectorError::InvalidMetadata(
                    "cluster sector offset overflows",
                ))?;
        let mut sector = u64::from(superblock.data_area_sector)
            .checked_add(offset)
            .ok_or(SectorError::InvalidMetadata("cluster sector overflows"))?;
        let mut remaining = cluster_size;
        while remaining > 0 {
            let count = remaining.min(chunk);
            let bytes = &silence[..(count as usize) * SECTOR_SIZE];
            source.write_sectors(sector, bytes)?;
            sector += count;
            remaining -= count;
        }
    }
    Ok(())
}

fn write_drive_usage(
    source: &mut impl SectorSource,
    superblock: &Superblock,
    usage: &BitTable,
) -> Result<(), SectorError> {
    let mut buffer = usage.as_bytes().to_vec();
    finalize_metadata_block(&mut buffer, superblock.drive_usage_start_sector)?;
    source.write_sectors(superblock.drive_usage_start_sector as u64, &buffer)?;

    let free = (0..superblock.cluster_count())
        .filter(|cluster| usage.get(*cluster as usize) == Some(false))
        .count();
    let free = u32::try_from(free)
        .map_err(|_| SectorError::InvalidMetadata("free cluster count overflows"))?;
    let mut sector = [0u8; SECTOR_SIZE];
    source.read_sector(0, &mut sector)?;
    write_u32_be(&mut sector, SUPERBLOCK_FREE_CLUSTERS_OFFSET, free);
    finalize_metadata_block(&mut sector, 0)?;
    source.write_sector(0, &sector)
}

fn write_allocation_table(
    source: &mut impl SectorSource,
    song: &mut WritableSong,
    runs: &[FileAllocationEntry],
) -> Result<(), SectorError> {
    song.allocation_buffer.fill(0);
    let mut entries = Vec::with_capacity(song.allocation.len() + runs.len());
    entries.extend_from_slice(song.allocation.entries());
    entries.extend_from_slice(runs);
    for (index, entry) in entries.iter().enumerate() {
        let offset = index * 8;
        if offset + 8 > song.allocation_buffer.len() {
            return Err(SectorError::InvalidMetadata(
                "song allocation table is full",
            ));
        }
        write_u32_be(&mut song.allocation_buffer, offset, entry.start_sector);
        write_u32_be(&mut song.allocation_buffer, offset + 4, entry.audio_blocks);
    }
    finalize_metadata_block(&mut song.allocation_buffer, song.allocation_sector)?;
    source
        .write_sectors(song.allocation_sector as u64, &song.allocation_buffer)
        .map(|_| ())
}

fn actual_wamples(
    song: &SongEntry,
    superblock: &Superblock,
    blocks: u32,
    requested: u32,
    silence_new: bool,
) -> Result<u32, SectorError> {
    if silence_new {
        return Ok(requested);
    }
    let wamples_per_block = song.wamples_per_block(superblock.audio_block_sectors)?;
    let actual = u64::from(blocks)
        .checked_mul(u64::from(wamples_per_block))
        .ok_or(SectorError::InvalidMetadata("song length overflows"))?;
    u32::try_from(actual).map_err(|_| SectorError::InvalidMetadata("song length overflows"))
}

fn write_song_metadata(
    source: &mut impl SectorSource,
    song: &mut WritableSong,
    audio_blocks: u32,
    wamples: u32,
    locate_edits: &[LocateEdit],
) -> Result<(), SectorError> {
    write_u32_be(&mut song.song_buffer, AUDIO_BLOCKS_OFFSET, audio_blocks);
    write_u32_be(&mut song.song_buffer, SONG_LENGTH_OFFSET, wamples);
    for edit in locate_edits {
        write_locate_position(&mut song.song_buffer, edit.index, edit.wamples)?;
    }
    finalize_metadata_block(&mut song.song_buffer, song.song_sector)?;
    source
        .write_sectors(song.song_sector as u64, &song.song_buffer)
        .map(|_| ())
}

/// Delete an empty song from a writable drive or drive image.
///
/// `project_index` and `song_index` are 1-based, matching the UI. Songs with
/// recorded audio are rejected; removing their allocation is a separate
/// operation so this cannot discard audio accidentally.
pub fn delete_song(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
) -> Result<(), SectorError> {
    mutate_with_commit(path, |fst| {
        delete_song_on_source(fst, project_index, song_index)
    })
}

fn delete_song_on_source(
    source: &mut impl SectorSource,
    project_index: usize,
    song_index: usize,
) -> Result<(), SectorError> {
    if project_index == 0 {
        return Err(SectorError::InvalidMetadata("project index is one-based"));
    }
    if song_index == 0 {
        return Err(SectorError::InvalidMetadata("song index is one-based"));
    }
    if !source.is_writable() {
        return Err(SectorError::ReadOnly);
    }

    let superblock = Superblock::read(source)?;
    let drive = DriveInfo::read(source)?;
    let max_projects = validate_project_geometry(&superblock)?;
    if project_index > drive.project_count as usize || project_index > max_projects {
        return Err(SectorError::InvalidMetadata(
            "project index is out of range",
        ));
    }
    let project_sector = drive
        .project_sectors(max_projects as u32)
        .nth(project_index - 1)
        .filter(|sector| *sector != 0)
        .ok_or(SectorError::InvalidMetadata(
            "project index is out of range",
        ))?;
    let max_songs = validate_song_geometry(&superblock)?;
    let mut project_buffer = [0u8; SECTOR_SIZE];
    source.read_sector(project_sector as u64, &mut project_buffer)?;
    let project = ProjectInfo::parse(&project_buffer);
    if song_index > project.song_count as usize || song_index > max_songs {
        return Err(SectorError::InvalidMetadata("song index is out of range"));
    }
    let song_sector = project
        .song_sectors(max_songs as u32)
        .nth(song_index - 1)
        .filter(|sector| *sector != 0)
        .ok_or(SectorError::InvalidMetadata("song index is out of range"))?;

    let song = SongEntry::read(source, song_sector)?;
    let allocation = superblock.read_file_allocation(source, song_sector)?;
    if song.wamples != 0 || song.audio_blocks != 0 || !allocation.is_empty() {
        return Err(SectorError::InvalidMetadata("song still contains audio"));
    }

    let total_entries = max_projects
        .checked_mul(max_songs)
        .ok_or(SectorError::InvalidMetadata("song entry count overflows"))?;
    let entry = song_sector
        .checked_sub(superblock.first_song_sector)
        .filter(|offset| offset % superblock.sectors_per_song == 0)
        .map(|offset| offset / superblock.sectors_per_song)
        .filter(|entry| (*entry as usize) < total_entries)
        .ok_or(SectorError::InvalidMetadata("song sector is out of range"))?;
    let mut usage = BitTable::read(
        source,
        superblock.song_usage_start_sector,
        superblock.song_usage_sectors,
    )?;
    if usage.set(entry as usize, false).is_none() {
        return Err(SectorError::InvalidMetadata("song usage entry is missing"));
    }

    for slot in song_index - 1..max_songs - 1 {
        let next = read_u32_be(&project_buffer, PROJECT_SONG_LIST_OFFSET + (slot + 1) * 4);
        write_u32_be(
            &mut project_buffer,
            PROJECT_SONG_LIST_OFFSET + slot * 4,
            next,
        );
    }
    write_u32_be(
        &mut project_buffer,
        PROJECT_SONG_LIST_OFFSET + (max_songs - 1) * 4,
        0,
    );
    let last_song = (0..max_songs)
        .map(|slot| read_u32_be(&project_buffer, PROJECT_SONG_LIST_OFFSET + slot * 4))
        .find(|sector| *sector != 0)
        .unwrap_or(0);
    write_u32_be(&mut project_buffer, PROJECT_LAST_SONG_OFFSET, last_song);
    write_u32_be(
        &mut project_buffer,
        PROJECT_SONG_COUNT_OFFSET,
        project.song_count - 1,
    );
    finalize_metadata_block(&mut project_buffer, project_sector)?;
    source.write_sector(project_sector as u64, &project_buffer)?;

    let mut usage_bytes = usage.as_bytes().to_vec();
    finalize_metadata_block(&mut usage_bytes, superblock.song_usage_start_sector)?;
    source.write_sectors(superblock.song_usage_start_sector as u64, &usage_bytes)?;
    write_song_count(source, &usage, total_entries)?;

    Ok(())
}

fn validate_project_geometry(superblock: &Superblock) -> Result<usize, SectorError> {
    let max_projects = superblock.max_projects;
    if max_projects == 0 || max_projects as usize > MAX_PROJECT_ENTRIES {
        return Err(SectorError::InvalidMetadata(
            "project slot count is out of range",
        ));
    }
    Ok(max_projects as usize)
}

fn validate_song_geometry(superblock: &Superblock) -> Result<usize, SectorError> {
    let max_songs = superblock.max_songs_per_project;
    if max_songs == 0 || max_songs as usize > MAX_SONGS_PER_PROJECT {
        return Err(SectorError::InvalidMetadata(
            "song slot count is out of range",
        ));
    }
    if superblock.sectors_per_song == 0 {
        return Err(SectorError::InvalidMetadata("sectors per song is zero"));
    }
    Ok(max_songs as usize)
}

fn write_song_count(
    source: &mut impl SectorSource,
    usage: &BitTable,
    total_entries: usize,
) -> Result<(), SectorError> {
    let song_count = (0..total_entries)
        .filter(|entry| usage.get(*entry) == Some(true))
        .count();
    let song_count = u32::try_from(song_count)
        .map_err(|_| SectorError::InvalidMetadata("song count overflows"))?;
    let mut superblock = [0u8; SECTOR_SIZE];
    source.read_sector(0, &mut superblock)?;
    write_u32_be(&mut superblock, SUPERBLOCK_CURRENT_SONGS_OFFSET, song_count);
    finalize_metadata_block(&mut superblock, 0)?;
    source.write_sector(0, &superblock)
}

fn read_u32_be(buffer: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        buffer[offset],
        buffer[offset + 1],
        buffer[offset + 2],
        buffer[offset + 3],
    ])
}

fn write_u32_be(buffer: &mut [u8], offset: usize, value: u32) {
    buffer[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

#[cfg(test)]
#[path = "mutation/tests.rs"]
mod tests;
