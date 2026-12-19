use super::*;
use crate::DriveCatalog;
use crate::OpenMode;
use crate::error::SectorError;
use crate::format::{AUDIO_BLOCK_SECTORS, MIN_TOTAL_SECTORS};
use crate::fst::commit::commit_ok_sectors;
use crate::fst::{LOCATE_PUNCH_IN, LOCATE_PUNCH_OUT};
use crate::pcm::decode_be_sample;
use crate::sector::SECTOR_SIZE;
use crate::tests::support::{MemorySource, allocation, song, superblock};
use crate::{create_song, format_image, set_song_length};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct FlakySource {
    inner: MemorySource,
    failing: bool,
}

impl FlakySource {
    fn with_sectors(count: usize) -> Self {
        Self {
            inner: MemorySource::with_sectors(count),
            failing: true,
        }
    }
}

impl SectorSource for FlakySource {
    fn sector_count(&self) -> u64 {
        self.inner.sector_count()
    }

    fn is_writable(&self) -> bool {
        self.inner.is_writable()
    }

    fn description(&self) -> &'static str {
        "flaky"
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        self.inner.read_sectors(start, buffer)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        if self.failing {
            return Err(SectorError::Io(std::io::Error::other(
                "injected write failure",
            )));
        }
        self.inner.write_sectors(start, buffer)
    }
}

struct TempPath(PathBuf);

impl TempPath {
    fn new() -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!("hd24_capture_{}_{}.h24", std::process::id(), id)))
    }
}

impl TempPath {
    fn path(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        crate::tests::support::remove_image_files(&self.0);
    }
}

fn song_audio(channels: u8, rate: u32, wamples: u32) -> SongAudio {
    SongAudio::new(
        superblock(3),
        song(channels, rate, 24, wamples),
        allocation(&[(1, 1)]),
    )
    .unwrap()
}

#[test]
fn song_capture_sink_writes_pending_samples_on_flush() {
    let mut sink = SongCaptureSink::new(song_audio(2, 48_000, 8), MemorySource::with_sectors(5));

    sink.write(0, 0, 1_000_000);
    sink.write(1, 0, 2_000_000);
    sink.write(0, 1, -1_000_000);
    sink.flush();

    assert_eq!(sink.take_error(), None);
    let (_, mut source) = sink.into_parts();
    let bytes = source.block_mut(1, 3);
    assert_eq!(decode_be_sample(&bytes[0..3], 24), Some(1_000_000));
    assert_eq!(decode_be_sample(&bytes[3..6], 24), Some(2_000_000));
    assert_eq!(decode_be_sample(&bytes[768..771], 24), Some(-1_000_000));
}

#[test]
fn song_capture_sink_writes_past_first_audio_block() {
    let audio = SongAudio::new(
        superblock(3),
        song(2, 48_000, 24, 512),
        allocation(&[(1, 2)]),
    )
    .unwrap();
    let wamples_per_block = audio.wamples_per_block();
    assert_eq!(wamples_per_block, 256);
    let mut sink = SongCaptureSink::new(audio, MemorySource::with_sectors(8));

    sink.write(wamples_per_block + 1, 0, -4_000_000);
    sink.flush();

    assert_eq!(sink.take_error(), None);
    let (_, mut source) = sink.into_parts();
    let bytes = source.block_mut(4, 3);
    assert_eq!(decode_be_sample(&bytes[3..6], 24), Some(-4_000_000));
}

#[test]
fn song_capture_sink_counts_only_new_audio_blocks_as_free_space_used() {
    let audio = SongAudio::new(
        superblock(3),
        song(2, 48_000, 24, 512),
        allocation(&[(1, 2)]),
    )
    .unwrap();
    let wamples_per_block = audio.wamples_per_block();
    let block_bytes = audio.block_bytes() as u64;
    let mut sink = SongCaptureSink::new(audio, MemorySource::with_sectors(8));
    sink.set_baseline_blocks(1);

    sink.write(0, 0, 1);
    sink.flush();
    assert_eq!(sink.free_bytes_used(), 0);

    sink.write(wamples_per_block + 1, 0, 2);
    sink.flush();
    assert_eq!(sink.free_bytes_used(), block_bytes);

    sink.write(wamples_per_block + 1, 1, 3);
    sink.flush();
    assert_eq!(sink.free_bytes_used(), block_bytes);
}

#[test]
fn song_capture_sink_duplicates_samples_for_high_rate_wamples() {
    let mut sink = SongCaptureSink::new(song_audio(4, 96_000, 8), MemorySource::with_sectors(5));

    sink.write(0, 0, 1_234_567);
    sink.flush();

    assert_eq!(sink.take_error(), None);
    let (_, mut source) = sink.into_parts();
    let bytes = source.block_mut(1, 3);
    assert_eq!(decode_be_sample(&bytes[0..3], 24), Some(1_234_567));
    assert_eq!(decode_be_sample(&bytes[384..387], 24), Some(1_234_567));
}

#[test]
fn song_capture_sink_reports_write_errors_on_flush() {
    let mut sink = SongCaptureSink::new(song_audio(2, 48_000, 1), MemorySource::with_sectors(5));

    sink.write(5, 0, 1);
    sink.flush();

    assert!(sink.take_error().is_some());
}

#[test]
fn song_capture_sink_keeps_failed_writes_for_retry() {
    let mut sink = SongCaptureSink::new(song_audio(2, 48_000, 4), FlakySource::with_sectors(5));

    sink.write(0, 0, 1_111_111);
    sink.flush();

    assert!(
        sink.take_error()
            .is_some_and(|error| error.contains("injected"))
    );
    assert_eq!(sink.pending.len(), 1);
    sink.source.failing = false;
    sink.flush();

    assert_eq!(sink.take_error(), None);
    assert!(sink.pending.is_empty());
    let bytes = sink.source.inner.block_mut(1, 3);
    assert_eq!(decode_be_sample(&bytes[0..3], 24), Some(1_111_111));
}

#[test]
fn song_capture_sink_preserves_first_error_and_all_pending_writes() {
    let mut sink = SongCaptureSink::new(song_audio(2, 48_000, 4), FlakySource::with_sectors(5));

    sink.write(0, 0, 1);
    sink.flush();
    sink.write(1, 0, 2);
    sink.flush();

    assert_eq!(
        sink.take_error(),
        Some("i/o error: injected write failure".to_owned())
    );
    assert_eq!(sink.pending.len(), 2);
}

#[test]
fn song_capture_sink_open_writes_to_selected_song() {
    let temp = TempPath::new();
    let bytes = vec![0u8; MIN_TOTAL_SECTORS as usize * SECTOR_SIZE];
    std::fs::write(temp.path(), bytes).unwrap();
    format_image(temp.path(), "Capture", "Project").unwrap();
    let song_index = create_song(temp.path(), 1, "Song", 48_000, 2).unwrap();
    set_song_length(temp.path(), 1, song_index, 8, true).unwrap();

    let mut sink = SongCaptureSink::open(temp.path(), 1, song_index).unwrap();
    sink.write(0, 0, 1_234_567);
    sink.flush();

    assert_eq!(sink.take_error(), None);
    let (audio, mut source) = SongAudio::open(temp.path(), 1, song_index).unwrap();
    let bytes = audio
        .read_track_wamples(source.inner_mut(), 0, 0, 1)
        .unwrap();
    assert_eq!(decode_be_sample(&bytes[0..3], 24), Some(1_234_567));
}

#[test]
fn recording_capture_commits_audio_and_admin_mirrors_at_stop() {
    let temp = TempPath::new();
    let bytes = vec![0u8; MIN_TOTAL_SECTORS as usize * SECTOR_SIZE];
    std::fs::write(temp.path(), bytes).unwrap();
    format_image(temp.path(), "Capture", "Project").unwrap();
    let song_index = create_song(temp.path(), 1, "Take", 48_000, 2).unwrap();
    let (preview, _) = SongAudio::open(temp.path(), 1, song_index).unwrap();
    let wamples_per_block = preview
        .song()
        .wamples_per_block(preview.superblock().audio_block_sectors)
        .unwrap();

    let shared = Arc::new(Mutex::new(Some(
        RecordingCapture::open(temp.path(), 1, song_index).unwrap(),
    )));
    let mut sink = SharedRecordingSink::new(shared);
    sink.write(0, 0, 987_654);
    sink.flush();
    assert_eq!(sink.take_error(), None);
    let capture = sink.take().unwrap();

    let commit = capture.commit(wamples_per_block).unwrap();
    assert_eq!(commit.final_wamples, wamples_per_block);
    assert_eq!(commit.used_clusters, vec![0]);

    let (audio, mut source) = SongAudio::open(temp.path(), 1, song_index).unwrap();
    assert_eq!(audio.song().wamples, wamples_per_block);
    assert_eq!(audio.song().audio_blocks, 1);
    let samples = audio
        .read_track_wamples(source.inner_mut(), 0, 0, 1)
        .unwrap();
    assert_eq!(decode_be_sample(&samples[0..3], 24), Some(987_654));
    assert!(commit_ok_sectors(&mut source, &[0], true).unwrap());

    let catalog = DriveCatalog::open(temp.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.free_clusters, 0);
}

#[test]
fn recording_capture_commits_staged_punch_locate_edits() {
    let temp = TempPath::new();
    let bytes = vec![0u8; MIN_TOTAL_SECTORS as usize * SECTOR_SIZE];
    std::fs::write(temp.path(), bytes).unwrap();
    format_image(temp.path(), "Capture", "Project").unwrap();
    let song_index = create_song(temp.path(), 1, "Take", 48_000, 2).unwrap();
    let (preview, _) = SongAudio::open(temp.path(), 1, song_index).unwrap();
    let wamples_per_block = preview
        .song()
        .wamples_per_block(preview.superblock().audio_block_sectors)
        .unwrap();

    let mut capture = RecordingCapture::open(temp.path(), 1, song_index).unwrap();
    capture.stage_locate_edit(LOCATE_PUNCH_IN, 1_000);
    capture.stage_locate_edit(LOCATE_PUNCH_OUT, 2_000);
    capture.write(0, 0, 123_456);
    capture.commit(wamples_per_block).unwrap();

    let catalog = DriveCatalog::open(temp.path(), OpenMode::ReadOnly).unwrap();
    let points = &catalog.projects[0].songs[0].locate_point_wamples;
    assert_eq!(points[LOCATE_PUNCH_IN], 1_000);
    assert_eq!(points[LOCATE_PUNCH_OUT], 2_000);
}

#[test]
fn recording_capture_extends_existing_song_beyond_its_end() {
    let temp = TempPath::new();
    let sectors = u64::from(MIN_TOTAL_SECTORS) + 2 * u64::from(AUDIO_BLOCK_SECTORS);
    let file = std::fs::File::create(temp.path()).unwrap();
    file.set_len(sectors * SECTOR_SIZE as u64).unwrap();
    drop(file);
    format_image(temp.path(), "Capture", "Project").unwrap();
    let song_index = create_song(temp.path(), 1, "Take", 48_000, 2).unwrap();
    let (preview, _) = SongAudio::open(temp.path(), 1, song_index).unwrap();
    let wamples_per_block = preview
        .song()
        .wamples_per_block(preview.superblock().audio_block_sectors)
        .unwrap();
    set_song_length(temp.path(), 1, song_index, wamples_per_block, true).unwrap();

    let mut capture = RecordingCapture::open(temp.path(), 1, song_index).unwrap();
    let beyond_end = wamples_per_block;
    capture.write(beyond_end, 0, 765_432);
    capture.flush();
    assert_eq!(capture.take_error(), None);

    let commit = capture.commit(beyond_end * 2).unwrap();
    assert!(commit.final_wamples >= beyond_end * 2);
    assert!(!commit.used_clusters.is_empty());

    let (audio, mut source) = SongAudio::open(temp.path(), 1, song_index).unwrap();
    assert!(audio.song().wamples >= beyond_end * 2);
    assert!(audio.song().audio_blocks >= 2);
    let samples = audio
        .read_track_wamples(source.inner_mut(), 0, beyond_end, 1)
        .unwrap();
    assert_eq!(decode_be_sample(&samples[0..3], 24), Some(765_432));
}

#[test]
fn recording_capture_commits_when_drive_runs_full() {
    let temp = TempPath::new();
    let file = std::fs::File::create(temp.path()).unwrap();
    file.set_len(u64::from(MIN_TOTAL_SECTORS) * SECTOR_SIZE as u64)
        .unwrap();
    drop(file);
    format_image(temp.path(), "Capture", "Project").unwrap();
    let song_index = create_song(temp.path(), 1, "Take", 48_000, 2).unwrap();
    let (preview, _) = SongAudio::open(temp.path(), 1, song_index).unwrap();
    let wamples_per_block = preview
        .song()
        .wamples_per_block(preview.superblock().audio_block_sectors)
        .unwrap();
    drop(preview);

    let mut capture = RecordingCapture::open(temp.path(), 1, song_index).unwrap();
    capture.write(0, 0, 111_111);
    capture.write(wamples_per_block, 0, 222_222);
    capture.flush();

    assert!(capture.is_full());

    let commit = capture.commit(wamples_per_block * 2).unwrap();
    assert_eq!(commit.final_wamples, wamples_per_block);
    assert_eq!(commit.used_clusters, vec![0]);

    let (audio, mut source) = SongAudio::open(temp.path(), 1, song_index).unwrap();
    assert_eq!(audio.song().wamples, wamples_per_block);
    assert_eq!(audio.song().audio_blocks, 1);
    let samples = audio
        .read_track_wamples(source.inner_mut(), 0, 0, 1)
        .unwrap();
    assert_eq!(decode_be_sample(&samples[0..3], 24), Some(111_111));
}
