use super::*;
use crate::audio::SongAudio;
use crate::format::{AUDIO_BLOCK_SECTORS, MIN_TOTAL_SECTORS, create_smart_hd24_image};
use crate::fst::{DriveInfo, ProjectInfo, Superblock, WordSwapSource};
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
            "hd24_rust_reverse_{tag}_{}_{}.h24",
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
    create_song(path.path(), 1, "Reverse", rate, tracks).unwrap();
    let mut source = open(path.path(), OpenMode::ReadWrite);
    set_song_length_on_source(&mut source, 1, 1, length, true).unwrap();
    path
}

fn pattern(length: u32, offset: i32) -> Vec<i32> {
    (0..length).map(|index| offset + index as i32 + 1).collect()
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
fn validated_range_accepts_a_selection_and_rejects_bad_ones() {
    assert_eq!(validated_range(3, 7, 10).unwrap(), (3, 7));
    assert!(matches!(
        validated_range(7, 7, 10),
        Err(ReverseError::InvalidRange(_))
    ));
    assert!(matches!(
        validated_range(8, 7, 10),
        Err(ReverseError::InvalidRange(_))
    ));
    assert!(matches!(
        validated_range(3, 11, 10),
        Err(ReverseError::InvalidRange(_))
    ));
}

#[test]
fn reverse_samples_reverses_sample_units() {
    let mut samples = [11, 12, 21, 22];
    reverse_samples(&mut samples);
    assert_eq!(samples, [22, 21, 12, 11]);

    let mut samples = [1, 2, 3];
    reverse_samples(&mut samples);
    assert_eq!(samples, [3, 2, 1]);
}

#[test]
fn reverse_track_wamples_swaps_head_and_tail_blocks() {
    let image = new_song(48_000, 2, 1);
    let block_wamples = {
        let mut source = open(image.path(), OpenMode::ReadOnly);
        audio_from_source(&mut source).wamples_per_block()
    };
    let length = block_wamples * 2 + 1;
    {
        let mut source = open(image.path(), OpenMode::ReadWrite);
        set_song_length_on_source(&mut source, 1, 1, length, true).unwrap();
    }

    let first = pattern(length, 0);
    let second = pattern(length, 1_000_000);
    write_samples(image.path(), 0, &first);
    write_samples(image.path(), 1, &second);
    set_range(image.path(), 0, length);

    reverse_track_wamples(image.path(), 1, 1, 0, 0, length).unwrap();

    let mut expected = first.clone();
    expected.reverse();
    assert_eq!(read_samples(image.path(), 0, 0, length), expected);
    assert_eq!(read_samples(image.path(), 1, 0, length), second);
}

#[test]
fn reverse_track_wamples_reverses_only_the_edit_range() {
    let image = new_song(48_000, 2, 20);
    let values = pattern(20, 0);
    write_samples(image.path(), 0, &values);

    reverse_track_wamples(image.path(), 1, 1, 0, 5, 15).unwrap();

    let expected: Vec<i32> = values[0..5]
        .iter()
        .chain(values[5..15].iter().rev())
        .chain(values[15..].iter())
        .copied()
        .collect();
    assert_eq!(read_samples(image.path(), 0, 0, 20), expected);
}

#[test]
fn reverse_track_wamples_swaps_samples_inside_high_rate_wamples() {
    let image = new_song(96_000, 12, 4);
    let values = [11, 12, 21, 22, 31, 32, 41, 42];
    write_samples(image.path(), 0, &values);

    reverse_track_wamples(image.path(), 1, 1, 0, 0, 4).unwrap();

    assert_eq!(
        read_samples(image.path(), 0, 0, 4),
        [42, 41, 32, 31, 22, 21, 12, 11]
    );
}

#[test]
fn reverse_edit_range_uses_edit_locate_points() {
    let image = new_song(48_000, 2, 20);
    let first = pattern(20, 0);
    let second = pattern(20, 1_000_000);
    write_samples(image.path(), 0, &first);
    write_samples(image.path(), 1, &second);
    set_range(image.path(), 5, 15);

    assert_eq!(reverse_edit_range(image.path(), 1, 1, &[0, 1]).unwrap(), 2);

    let expected = |values: &[i32]| -> Vec<i32> {
        values[0..5]
            .iter()
            .chain(values[5..15].iter().rev())
            .chain(values[15..].iter())
            .copied()
            .collect()
    };
    assert_eq!(read_samples(image.path(), 0, 0, 20), expected(&first));
    assert_eq!(read_samples(image.path(), 1, 0, 20), expected(&second));
}

#[test]
fn double_reverse_restores_the_original_audio() {
    let image = new_song(48_000, 2, 10);
    let values = pattern(10, 0);
    write_samples(image.path(), 0, &values);

    reverse_track_wamples(image.path(), 1, 1, 0, 2, 8).unwrap();
    reverse_track_wamples(image.path(), 1, 1, 0, 2, 8).unwrap();

    assert_eq!(read_samples(image.path(), 0, 0, 10), values);
}

#[test]
fn reverse_track_wamples_rejects_invalid_track_and_range() {
    let image = new_song(48_000, 2, 20);
    let values = pattern(20, 0);
    write_samples(image.path(), 0, &values);

    assert!(matches!(
        reverse_track_wamples(image.path(), 1, 1, 2, 0, 20),
        Err(ReverseError::Audio(AudioError::TrackOutOfRange { .. }))
    ));
    assert!(matches!(
        reverse_track_wamples(image.path(), 1, 1, 0, 0, 21),
        Err(ReverseError::InvalidRange(_))
    ));
    assert_eq!(read_samples(image.path(), 0, 0, 20), values);
}

#[test]
fn reverse_track_wamples_rejects_write_protected_song() {
    let image = new_song(48_000, 2, 20);
    let values = pattern(20, 0);
    write_samples(image.path(), 0, &values);
    set_song_write_protected(image.path(), 1, 1, true).unwrap();

    assert!(matches!(
        reverse_track_wamples(image.path(), 1, 1, 0, 0, 20),
        Err(ReverseError::WriteProtected)
    ));
    assert_eq!(read_samples(image.path(), 0, 0, 20), values);
}

#[cfg(unix)]
#[test]
fn reverse_track_wamples_rejects_read_only_source() {
    use std::os::unix::fs::PermissionsExt;

    let image = new_song(48_000, 2, 20);
    let values = pattern(20, 0);
    write_samples(image.path(), 0, &values);
    let mut permissions = std::fs::metadata(image.path()).unwrap().permissions();
    permissions.set_mode(0o444);
    std::fs::set_permissions(image.path(), permissions).unwrap();

    assert!(matches!(
        reverse_track_wamples(image.path(), 1, 1, 0, 0, 20),
        Err(ReverseError::ReadOnly)
    ));
}
