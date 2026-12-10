use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;

use crate::audio::{AudioError, SongAudio, TrackWampleWrite};
use crate::error::SectorError;
use crate::fst::LOCATE_POINT_COUNT;
use crate::playback::{CAPTURE_BLOCK_WAMPLES, CaptureSink};
use crate::sector::SectorSource;

/// Sink error reported once recording reaches the end of the free audio blocks.
pub const DRIVE_FULL_ERROR: &str = "HD_IS_FULL";

pub const ADMIN_COMMIT_ORDER: &[&str] = &[
    "audio",
    "song_entry",
    "locate_points",
    "allocation",
    "drive_usage",
    "clear_pending",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminWrite {
    SongEntry,
    LocatePoints,
    Allocation,
    DriveUsage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocateEdit {
    pub index: usize,
    pub wamples: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingCommit {
    pub final_wamples: u32,
    pub admin_writes: Vec<AdminWrite>,
    pub locate_edits: Vec<LocateEdit>,
    pub released_clusters: Vec<u32>,
    pub audio_blocks_flushed: usize,
}

#[derive(Debug)]
pub struct RecordingSession {
    committed_wamples: u32,
    final_wamples: u32,
    reservations: BTreeSet<u32>,
    released_clusters: Vec<u32>,
    recorded_wamples: usize,
    locate_edits: BTreeMap<usize, u32>,
}

impl RecordingSession {
    pub fn begin(_first_pass: bool, committed_wamples: u32) -> Self {
        Self {
            committed_wamples,
            final_wamples: committed_wamples,
            reservations: BTreeSet::new(),
            released_clusters: Vec::new(),
            recorded_wamples: 0,
            locate_edits: BTreeMap::new(),
        }
    }

    pub fn stage_locate_edit(&mut self, index: usize, wamples: u32) {
        if index < LOCATE_POINT_COUNT {
            self.locate_edits.insert(index, wamples);
        }
    }

    pub fn reserve_cluster(&mut self, cluster: u32) -> bool {
        self.reservations.insert(cluster)
    }

    pub fn is_reserved(&self, cluster: u32) -> bool {
        self.reservations.contains(&cluster)
    }

    pub fn release_clusters_beyond(
        &mut self,
        final_wample: u32,
        wamples_per_cluster: u32,
    ) -> Vec<u32> {
        let keep_through = final_wample.div_ceil(wamples_per_cluster.max(1));
        let released = self
            .reservations
            .iter()
            .copied()
            .filter(|cluster| *cluster > keep_through)
            .collect::<Vec<_>>();
        for cluster in &released {
            self.reservations.remove(cluster);
        }
        self.released_clusters.extend(&released);
        released
    }

    pub fn record_wample(&mut self, _wample: u32, _track: usize, _sample: i32) {
        self.recorded_wamples += 1;
    }

    pub fn mirror_song_wamples(&mut self, wamples: u32) {
        self.final_wamples = wamples;
    }

    pub fn pending_admin_writes(&self) -> Vec<AdminWrite> {
        let mut writes = vec![AdminWrite::SongEntry];
        if !self.locate_edits.is_empty() {
            writes.push(AdminWrite::LocatePoints);
        }
        writes.push(AdminWrite::Allocation);
        writes.push(AdminWrite::DriveUsage);
        writes
    }

    pub fn commit(self) -> RecordingCommit {
        let final_wamples = self.final_wamples.max(self.committed_wamples);
        let admin_writes = self.pending_admin_writes();
        let locate_edits = self
            .locate_edits
            .into_iter()
            .map(|(index, wamples)| LocateEdit { index, wamples })
            .collect();
        RecordingCommit {
            final_wamples,
            admin_writes,
            locate_edits,
            released_clusters: self.released_clusters,
            audio_blocks_flushed: self.recorded_wamples / CAPTURE_BLOCK_WAMPLES,
        }
    }
}

pub struct SongCaptureSink<S: SectorSource = Box<dyn SectorSource>> {
    audio: SongAudio,
    source: S,
    pending: BTreeMap<(u32, usize), i32>,
    last_error: Option<String>,
    full: bool,
    baseline_blocks: u32,
    used_new_blocks: BTreeSet<u32>,
}

impl SongCaptureSink {
    pub fn open(image: &Path, project: usize, song: usize) -> Result<Self, AudioError> {
        let (audio, source) = SongAudio::open_for_write(image, project, song)?;
        if !source.is_writable() {
            return Err(AudioError::Sector(SectorError::ReadOnly));
        }
        Ok(Self::new(audio, source.into_inner()))
    }
}

impl<S: SectorSource> SongCaptureSink<S> {
    pub fn new(audio: SongAudio, source: S) -> Self {
        Self {
            audio,
            source,
            pending: BTreeMap::new(),
            last_error: None,
            full: false,
            baseline_blocks: 0,
            used_new_blocks: BTreeSet::new(),
        }
    }

    /// Set how many audio blocks already belonged to the song before this
    /// take started. Blocks at or beyond this count consume free drive space.
    pub fn set_baseline_blocks(&mut self, blocks: u32) {
        self.baseline_blocks = blocks;
        self.used_new_blocks.clear();
    }

    /// Bytes occupied by audio blocks allocated during this take.
    pub fn free_bytes_used(&self) -> u64 {
        let blocks = u64::try_from(self.used_new_blocks.len()).unwrap_or(u64::MAX);
        blocks.saturating_mul(self.audio.block_bytes() as u64)
    }

    /// Whether the take ran out of free audio blocks.
    pub fn is_full(&self) -> bool {
        self.full
    }

    pub fn into_parts(self) -> (SongAudio, S) {
        (self.audio, self.source)
    }

    pub fn flush_pending(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let wamples_per_block = self.audio.wamples_per_block();
        if wamples_per_block == 0 {
            self.last_error
                .get_or_insert_with(|| "audio wamples per block is zero".to_owned());
            return;
        }
        let Ok(chanmult) = usize::try_from(self.audio.chanmult()) else {
            self.last_error
                .get_or_insert_with(|| "channel multiplier overflows usize".to_owned());
            return;
        };
        let mut by_block: BTreeMap<u32, BTreeMap<usize, Vec<(u32, i32)>>> = BTreeMap::new();
        for ((wample, track), sample) in &self.pending {
            let block_index = wample / wamples_per_block;
            by_block
                .entry(block_index)
                .or_default()
                .entry(*track)
                .or_default()
                .push((*wample, *sample));
        }

        let mut failed = Vec::new();
        for (block_index, tracks) in by_block {
            let mut block_original = Vec::new();
            let mut prepared: Vec<(u32, u32, Vec<i32>)> = Vec::new();
            let mut block_invalid = false;
            for (track, mut writes) in tracks {
                writes.sort_by_key(|(wample, _)| *wample);
                for &(wample, sample) in &writes {
                    block_original.push(((wample, track), sample));
                }
                let Ok(track_u32) = u32::try_from(track) else {
                    self.last_error
                        .get_or_insert_with(|| format!("track index {track} overflows u32"));
                    block_invalid = true;
                    continue;
                };
                let mut index = 0;
                while index < writes.len() {
                    let start_wample = writes[index].0;
                    let mut end = index + 1;
                    while end < writes.len() && writes[end].0 == writes[end - 1].0 + 1 {
                        end += 1;
                    }
                    let chunk = &writes[index..end];
                    prepared.push((
                        track_u32,
                        start_wample,
                        Self::expand_samples(chunk, chanmult),
                    ));
                    index = end;
                }
            }
            if block_invalid || prepared.is_empty() {
                failed.extend(block_original);
                continue;
            }
            let write_refs: Vec<TrackWampleWrite<'_>> = prepared
                .iter()
                .map(|(track, start_wample, samples)| TrackWampleWrite {
                    track: *track,
                    start_wample: *start_wample,
                    samples,
                })
                .collect();
            if let Err(error) =
                self.audio
                    .write_block_wamples(&mut self.source, block_index, &write_refs)
            {
                if matches!(
                    error,
                    AudioError::BlockOutOfRange { .. } | AudioError::RangeOutOfRange { .. }
                ) {
                    self.full = true;
                    self.last_error
                        .get_or_insert_with(|| DRIVE_FULL_ERROR.to_owned());
                } else {
                    self.last_error.get_or_insert_with(|| error.to_string());
                    failed.extend(block_original);
                }
                continue;
            }
            if block_index >= self.baseline_blocks {
                self.used_new_blocks.insert(block_index);
            }
        }

        self.pending.clear();
        for (key, sample) in failed {
            self.pending.insert(key, sample);
        }
    }

    fn expand_samples(writes: &[(u32, i32)], chanmult: usize) -> Vec<i32> {
        let mut samples = Vec::with_capacity(writes.len().saturating_mul(chanmult));
        for (_, sample) in writes {
            samples.push(*sample);
            for _ in 1..chanmult {
                samples.push(*sample);
            }
        }
        samples
    }
}

impl<S: SectorSource> CaptureSink for SongCaptureSink<S> {
    fn write(&mut self, wample: u32, track: usize, sample: i32) {
        self.pending.insert((wample, track), sample);
    }

    fn flush(&mut self) {
        self.flush_pending();
    }

    fn take_error(&mut self) -> Option<String> {
        self.last_error.take()
    }
}

pub struct RecordingCapture {
    path: PathBuf,
    project: usize,
    song: usize,
    first_pass: bool,
    clusters: Vec<u32>,
    sink: SongCaptureSink<Box<dyn SectorSource>>,
    session: RecordingSession,
}

impl RecordingCapture {
    pub fn open(image: &Path, project: usize, song: usize) -> Result<Self, AudioError> {
        let target = crate::mutation::open_recording_target(image, project, song)?;
        let clusters = crate::mutation::plan_all_free_recording_clusters(image, project, song)?;
        let runs = crate::mutation::allocation_runs_for_clusters(&clusters, &target.superblock)?;
        let mut allocation = target.allocation.clone();
        allocation.append(&runs)?;
        let blocks_per_cluster = target.superblock.audio_blocks_per_cluster;
        if blocks_per_cluster == 0 {
            return Err(AudioError::Sector(SectorError::InvalidMetadata(
                "audio blocks per cluster is zero",
            )));
        }
        let added_blocks = u32::try_from(clusters.len())
            .map_err(|_| {
                AudioError::Sector(SectorError::InvalidMetadata("cluster count overflows"))
            })?
            .saturating_mul(blocks_per_cluster);
        let capacity_blocks =
            target
                .song
                .audio_blocks
                .checked_add(added_blocks)
                .ok_or(AudioError::Sector(SectorError::InvalidMetadata(
                    "audio block count overflows",
                )))?;
        let wamples_per_block = target
            .song
            .wamples_per_block(target.superblock.audio_block_sectors)
            .map_err(|_| {
                AudioError::Sector(SectorError::InvalidMetadata(
                    "song wample geometry is invalid",
                ))
            })?;
        let capacity_wamples = u64::from(capacity_blocks)
            .checked_mul(u64::from(wamples_per_block))
            .and_then(|value| u32::try_from(value).ok())
            .ok_or(AudioError::Sector(SectorError::InvalidMetadata(
                "recording capacity overflows",
            )))?;
        let mut preview_song = target.song.clone();
        preview_song.audio_blocks = capacity_blocks;
        preview_song.wamples = target.song.wamples.max(capacity_wamples);
        let baseline_blocks =
            u32::try_from(target.allocation.total_audio_blocks()).map_err(|_| {
                AudioError::Sector(SectorError::InvalidMetadata(
                    "existing audio block count overflows",
                ))
            })?;
        let audio = SongAudio::new(target.superblock, preview_song, allocation)?;
        let mut sink = SongCaptureSink::new(audio, target.source.into_inner());
        sink.set_baseline_blocks(baseline_blocks);
        Ok(Self {
            path: image.to_path_buf(),
            project,
            song,
            first_pass: target.first_pass,
            clusters,
            sink,
            session: RecordingSession::begin(target.first_pass, target.song.wamples),
        })
    }

    pub fn stage_locate_edit(&mut self, index: usize, wamples: u32) {
        self.session.stage_locate_edit(index, wamples);
    }

    pub fn write(&mut self, wample: u32, track: usize, sample: i32) {
        self.session.record_wample(wample, track, sample);
        self.sink.write(wample, track, sample);
    }

    pub fn flush(&mut self) {
        self.sink.flush();
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.sink.take_error()
    }

    pub fn has_writes(&self) -> bool {
        self.session.recorded_wamples > 0 || !self.session.locate_edits.is_empty()
    }

    /// Bytes occupied by audio blocks allocated during this take.
    pub fn free_bytes_used(&self) -> u64 {
        self.sink.free_bytes_used()
    }

    /// Whether the take ran out of free audio blocks.
    pub fn is_full(&self) -> bool {
        self.sink.is_full()
    }

    pub fn commit(
        self,
        final_wamples: u32,
    ) -> Result<crate::mutation::RecordingCommitResult, SectorError> {
        let mut this = self;
        this.sink.flush();
        if let Some(error) = this.sink.take_error()
            && error != DRIVE_FULL_ERROR
        {
            release_recording_reservations(&this.path, &this.clusters);
            return Err(SectorError::Io(io::Error::other(error)));
        }
        this.session.mirror_song_wamples(final_wamples);
        let commit = this.session.commit();
        let result = crate::mutation::commit_recording_with_locate_edits(
            &this.path,
            this.project,
            this.song,
            this.first_pass,
            commit.final_wamples,
            &this.clusters,
            &commit.locate_edits,
        );
        if result.is_err() {
            release_recording_reservations(&this.path, &this.clusters);
        }
        result
    }

    pub fn cancel(self) {
        release_recording_reservations(&self.path, &self.clusters);
    }
}

fn release_recording_reservations(path: &Path, clusters: &[u32]) {
    crate::mutation::release_recording_clusters(path, clusters);
}

pub struct SharedRecordingSink {
    inner: Arc<Mutex<Option<RecordingCapture>>>,
}

impl SharedRecordingSink {
    pub fn new(inner: Arc<Mutex<Option<RecordingCapture>>>) -> Self {
        Self { inner }
    }

    pub fn take(&self) -> Option<RecordingCapture> {
        self.lock().take()
    }

    pub fn stage_locate_edit(&self, index: usize, wamples: u32) {
        if let Some(capture) = self.lock().as_mut() {
            capture.stage_locate_edit(index, wamples);
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<RecordingCapture>> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

impl CaptureSink for SharedRecordingSink {
    fn write(&mut self, wample: u32, track: usize, sample: i32) {
        if let Some(capture) = self.lock().as_mut() {
            capture.write(wample, track, sample);
        }
    }

    fn flush(&mut self) {
        if let Some(capture) = self.lock().as_mut() {
            capture.flush();
        }
    }

    fn stage_locate_edit(&mut self, index: usize, wamples: u32) {
        SharedRecordingSink::stage_locate_edit(self, index, wamples);
    }

    fn take_error(&mut self) -> Option<String> {
        self.lock().as_mut().and_then(RecordingCapture::take_error)
    }
}

#[cfg(test)]
#[path = "recording/tests.rs"]
mod tests;
