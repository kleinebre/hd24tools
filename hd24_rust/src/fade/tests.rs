use super::*;
use crate::audio::SongAudio;
use crate::format::{AUDIO_BLOCK_SECTORS, MIN_TOTAL_SECTORS, create_smart_hd24_image};
use crate::fst::{
    DriveInfo, LOCATE_EDIT_IN, LOCATE_EDIT_OUT, ProjectInfo, Superblock, WordSwapSource,
};
use crate::mutation::{
    create_song, set_song_length_on_source, set_song_locate_position, set_song_write_protected,
};
use crate::pcm::{decode_be_sample, sample_bytes};
use crate::sector::SectorSource;
use crate::{FormatParams, OpenMode, open_sector_source};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(tag: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "hd24_rust_fade_{tag}_{}_{}.h24",
            std::process::id(),
            id
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        crate::tests::support::remove_image_files(&self.0);
    }
}

type Source = WordSwapSource<Box<dyn SectorSource>>;

fn open(path: &Path, mode: OpenMode) -> Source {
    WordSwapSource::new(open_sector_source(path, mode).unwrap())
}

fn audio_from_source(source: &mut Source) -> SongAudio {
    let superblock = Superblock::read(source).unwrap();
    let drive = DriveInfo::read(source).unwrap();
    let project_sector = drive
        .project_sectors(superblock.max_projects)
        .next()
        .unwrap();
    let project = ProjectInfo::read(source, project_sector).unwrap();
    let song_sector = project
        .song_sectors(superblock.max_songs_per_project)
        .next()
        .unwrap();
    let song = crate::fst::SongEntry::read(source, song_sector).unwrap();
    let allocation = superblock
        .read_file_allocation(source, song_sector)
        .unwrap();
    SongAudio::new(superblock, song, allocation).unwrap()
}

fn empty_image() -> TempPath {
    let path = TempPath::new("image");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 8;
    create_smart_hd24_image(path.path(), &FormatParams::new(total_sectors), false).unwrap();
    path
}

fn new_song(rate: u32, tracks: u32, length: u32) -> TempPath {
    let path = empty_image();
    create_song(path.path(), 1, "Fade", rate, tracks).unwrap();
    let mut source = open(path.path(), OpenMode::ReadWrite);
    set_song_length_on_source(&mut source, 1, 1, length, true).unwrap();
    path
}

fn pattern(length: u32, offset: i32) -> Vec<i32> {
    (0..length)
        .map(|index| offset + index as i32 + 100)
        .collect()
}

fn decode_samples(bytes: &[u8], bits: u16) -> Vec<i32> {
    let width = sample_bytes(bits).unwrap();
    bytes
        .chunks_exact(width)
        .map(|chunk| decode_be_sample(chunk, bits).unwrap())
        .collect()
}

fn read_samples(path: &Path, track: u32, start: u32, count: u32) -> Vec<i32> {
    let mut source = open(path, OpenMode::ReadOnly);
    let audio = audio_from_source(&mut source);
    let bytes = audio
        .read_track_wamples(source.inner_mut(), track, start, count)
        .unwrap();
    decode_samples(&bytes, audio.bits_per_sample())
}

fn write_samples(path: &Path, track: u32, values: &[i32]) {
    let mut source = open(path, OpenMode::ReadWrite);
    let audio = audio_from_source(&mut source);
    audio
        .write_track_wamples(source.inner_mut(), track, 0, values)
        .unwrap();
}

fn set_range(path: &Path, start: u32, end: u32) {
    set_song_locate_position(path, 1, 1, LOCATE_EDIT_IN, start).unwrap();
    set_song_locate_position(path, 1, 1, LOCATE_EDIT_OUT, end).unwrap();
}

#[test]
fn fade_gain_linear_endpoints() {
    assert_eq!(fade_gain(FadeKind::In, 0, 10), 0.0);
    assert_eq!(fade_gain(FadeKind::In, 9, 10), 1.0);
    assert_eq!(fade_gain(FadeKind::Out, 0, 10), 1.0);
    assert_eq!(fade_gain(FadeKind::Out, 9, 10), 0.0);
}

#[test]
fn apply_fade_to_samples_linear_in_and_out() {
    let mut samples = vec![1000; 5];
    apply_fade_to_samples(&mut samples, FadeKind::In, 24).unwrap();
    assert_eq!(samples, [0, 250, 500, 750, 1000]);

    let mut samples = vec![1000; 5];
    apply_fade_to_samples(&mut samples, FadeKind::Out, 24).unwrap();
    assert_eq!(samples, [1000, 750, 500, 250, 0]);
}

#[test]
fn fade_track_wamples_only_affects_range_and_track() {
    let image = new_song(48_000, 2, 10);
    let values = pattern(10, 0);
    write_samples(image.path(), 0, &values);
    write_samples(image.path(), 1, &values);

    fade_track_wamples(image.path(), 1, 1, 0, 2, 7, FadeKind::In).unwrap();

    let actual = read_samples(image.path(), 0, 0, 10);
    let mut expected = values.clone();
    for (i, idx) in (2..7).enumerate() {
        let gain = fade_gain(FadeKind::In, i as u64, 5);
        expected[idx] = ((expected[idx] as f32) * gain).round() as i32;
    }
    assert_eq!(actual, expected);
    assert_eq!(read_samples(image.path(), 1, 0, 10), values);
}

#[test]
fn fade_edit_range_uses_locate_points() {
    let image = new_song(48_000, 2, 10);
    let values = pattern(10, 0);
    write_samples(image.path(), 0, &values);
    set_range(image.path(), 3, 8);

    let count = fade_edit_range(image.path(), 1, 1, &[0], FadeKind::Out).unwrap();
    assert_eq!(count, 1);

    let actual = read_samples(image.path(), 0, 0, 10);
    let mut expected = values.clone();
    for (i, idx) in (3..8).enumerate() {
        let gain = fade_gain(FadeKind::Out, i as u64, 5);
        expected[idx] = ((expected[idx] as f32) * gain).round() as i32;
    }
    assert_eq!(actual, expected);
}

#[test]
fn fade_track_wamples_rejects_invalid_range_and_write_protected() {
    let image = new_song(48_000, 2, 10);
    let values = pattern(10, 0);
    write_samples(image.path(), 0, &values);

    assert!(matches!(
        fade_track_wamples(image.path(), 1, 1, 0, 5, 5, FadeKind::In),
        Err(FadeError::InvalidRange(_))
    ));

    set_song_write_protected(image.path(), 1, 1, true).unwrap();
    assert!(matches!(
        fade_track_wamples(image.path(), 1, 1, 0, 2, 8, FadeKind::Out),
        Err(FadeError::WriteProtected)
    ));
}

#[test]
fn fade_high_rate_spans_wample_samples() {
    let image = new_song(96_000, 12, 4); // chanmult 2 => 8 samples
    let values = vec![1000; 8];
    write_samples(image.path(), 0, &values);

    fade_track_wamples(image.path(), 1, 1, 0, 0, 4, FadeKind::Out).unwrap();
    let actual = read_samples(image.path(), 0, 0, 4);
    // 8 samples total, linear out: [1000, 857, 714, 571, 429, 286, 143, 0]
    assert_eq!(actual[0], 1000);
    assert_eq!(actual[7], 0);
    assert!(actual[1] < actual[0]);
    assert!(actual[6] > actual[7]);
}
