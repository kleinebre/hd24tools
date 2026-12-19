use super::*;
use crate::audio::SongAudio;
use crate::format::{
    AUDIO_BLOCK_SECTORS, FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image,
};
use crate::fst::{
    DriveInfo, LOCATE_EDIT_IN, LOCATE_EDIT_OUT, ProjectInfo, SongEntry, Superblock, WordSwapSource,
};
use crate::mutation::{create_song, set_song_length, set_song_locate_position};
use crate::read_pcm_wav_file;
use crate::sector::SectorSource;
use crate::{OpenMode, SampleFormat, open_sector_source};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempImage(PathBuf);

impl TempImage {
    fn new() -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "hd24_rust_clipboard_{}_{}.h24",
            std::process::id(),
            id
        )))
    }
}

impl Drop for TempImage {
    fn drop(&mut self) {
        crate::tests::support::remove_image_files(&self.0);
    }
}

struct TempOutput(PathBuf);

impl TempOutput {
    fn new() -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24_rust_clipboard_out_{}_{}",
            std::process::id(),
            id
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempOutput {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture() -> (TempImage, u32) {
    let image = TempImage::new();
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS;
    create_smart_hd24_image(image.0.as_path(), &FormatParams::new(total_sectors), false).unwrap();
    let song = create_song(image.0.as_path(), 1, "Song", 48_000, 3).unwrap();
    let wamples = set_song_length(image.0.as_path(), 1, song, 16, true).unwrap();
    (image, wamples)
}

fn request(image: &TempImage, output: &TempOutput, start: u32, end: u32) -> CopyRequest {
    CopyRequest {
        image: image.0.clone(),
        project: 1,
        song: 1,
        tracks: vec![true, false, true],
        start_wample: start,
        end_wample: end,
        song_wamples: end.max(1),
        sample_rate: 48_000,
        output_dir: output.0.clone(),
    }
}

type Source = WordSwapSource<Box<dyn SectorSource>>;

fn open_source(path: &Path, mode: OpenMode) -> Source {
    WordSwapSource::new(open_sector_source(path, mode).unwrap())
}

fn write_samples(path: &Path, track: u32, values: &[i32]) {
    let mut source = open_source(path, OpenMode::ReadWrite);
    let superblock = Superblock::read(&mut source).unwrap();
    let drive = DriveInfo::read(&mut source).unwrap();
    let project_sector = drive
        .project_sectors(superblock.max_projects)
        .next()
        .unwrap();
    let project = ProjectInfo::read(&mut source, project_sector).unwrap();
    let song_sector = project
        .song_sectors(superblock.max_songs_per_project)
        .next()
        .unwrap();
    let song = SongEntry::read(&mut source, song_sector).unwrap();
    let allocation = superblock
        .read_file_allocation(&mut source, song_sector)
        .unwrap();
    let audio = SongAudio::new(superblock, song, allocation).unwrap();
    audio
        .write_track_wamples(source.inner_mut(), track, 0, values)
        .unwrap();
}

#[test]
fn clipboard_paths_live_in_the_system_temp_dir() {
    assert!(clipboard_dir().starts_with(std::env::temp_dir()));
    assert_eq!(clipboard_dir().file_name().unwrap(), CLIPBOARD_DIR_NAME);
    assert_eq!(clipboard_path().file_name().unwrap(), CLIPBOARD_FILENAME);
    assert_eq!(clipboard_path().parent(), Some(clipboard_dir().as_path()));
}

#[test]
fn sample_multiplier_distinguishes_high_rate_songs() {
    assert_eq!(sample_multiplier(44_100), 1);
    assert_eq!(sample_multiplier(48_000), 1);
    assert_eq!(sample_multiplier(88_200), 2);
    assert_eq!(sample_multiplier(96_000), 2);
}

#[test]
fn estimated_bytes_follows_the_documented_formula() {
    assert_eq!(estimated_bytes(100, 1, 1, 3), 344);
    assert_eq!(estimated_bytes(100, 2, 3, 3), 1_844);
    assert!(estimated_bytes(u32::MAX, 2, u16::MAX, 4) > MAX_CLIPBOARD_BYTES);
}

#[test]
fn one_gibibyte_is_the_inclusive_size_limit() {
    assert!(!exceeds_size_limit(MAX_CLIPBOARD_BYTES));
    assert!(exceeds_size_limit(MAX_CLIPBOARD_BYTES + 1));
    assert!(exceeds_size_limit(estimated_bytes(u32::MAX, 1, 1, 3)));
}

#[test]
fn clear_clipboard_at_removes_only_the_clipboard_file() {
    let output = TempOutput::new();
    let clipboard = output.0.join(CLIPBOARD_FILENAME);
    let other = output.0.join("keep.wav");
    std::fs::write(&clipboard, b"old").unwrap();
    std::fs::write(&other, b"keep").unwrap();

    clear_clipboard_at(&output.0).unwrap();
    clear_clipboard_at(&output.0).unwrap();

    assert!(!clipboard.exists());
    assert!(other.exists());
}

#[test]
fn copy_region_requires_selected_tracks() {
    let (image, output) = (TempImage::new(), TempOutput::new());
    let mut options = request(&image, &output, 0, 16);
    options.tracks = vec![false; 3];

    assert!(matches!(
        copy_region_to_clipboard(&options, None),
        Err(ClipboardError::NoSelectedTracks)
    ));
}

#[test]
fn copy_region_rejects_invalid_edit_ranges() {
    let (image, output) = (TempImage::new(), TempOutput::new());
    let mut options = request(&image, &output, 8, 8);
    assert!(matches!(
        copy_region_to_clipboard(&options, None),
        Err(ClipboardError::InvalidRange(_))
    ));
    options.start_wample = 12;
    options.end_wample = 8;
    assert!(matches!(
        copy_region_to_clipboard(&options, None),
        Err(ClipboardError::InvalidRange(_))
    ));
    options.start_wample = 0;
    options.end_wample = 17;
    options.song_wamples = 16;
    assert!(matches!(
        copy_region_to_clipboard(&options, None),
        Err(ClipboardError::InvalidRange(_))
    ));
}

#[test]
fn copy_region_prechecks_the_size_before_transfer() {
    let (image, _wamples) = fixture();
    let output = TempOutput::new();
    let mut options = request(&image, &output, 0, u32::MAX);
    options.song_wamples = u32::MAX;

    assert!(matches!(
        copy_region_to_clipboard(&options, None),
        Err(ClipboardError::TooLong)
    ));
    assert!(!output.0.join(CLIPBOARD_FILENAME).exists());
}

#[test]
fn copy_region_writes_a_24_bit_multitrack_clipboard_wav() {
    let (image, wamples) = fixture();
    let output = TempOutput::new();
    set_song_locate_position(image.0.as_path(), 1, 1, LOCATE_EDIT_IN, 2).unwrap();
    set_song_locate_position(image.0.as_path(), 1, 1, LOCATE_EDIT_OUT, 10).unwrap();
    let mut options = request(&image, &output, 2, 10);
    options.song_wamples = wamples;
    let percent = RefCell::new(0);

    let clipboard = copy_region_to_clipboard(
        &options,
        Some(&|progress: &TransferProgress| {
            *percent.borrow_mut() = progress.percent();
        }),
    )
    .unwrap();

    assert_eq!(clipboard.path, clipboard_path_for(&output));
    assert_eq!(clipboard.channels, 2);
    assert_eq!(*percent.borrow(), 100);
    let wav = read_pcm_wav_file(&clipboard.path).unwrap();
    assert_eq!(wav.channels, 2);
    assert_eq!(wav.sample_rate, 48_000);
    assert_eq!(wav.bits_per_sample, 24);
    assert_eq!(wav.samples.len(), 8 * 2);
}

#[test]
fn copy_region_replaces_a_stale_clipboard_wav() {
    let (image, wamples) = fixture();
    let output = TempOutput::new();
    let stale = output.0.join(CLIPBOARD_FILENAME);
    std::fs::write(&stale, b"stale").unwrap();
    let mut options = request(&image, &output, 0, 8);
    options.song_wamples = wamples;
    options.tracks = vec![true, true, true];

    let clipboard = copy_region_to_clipboard(&options, None).unwrap();

    assert_eq!(clipboard.channels, 3);
    assert_eq!(read_pcm_wav_file(&clipboard.path).unwrap().channels, 3);
}

#[test]
fn copy_mix_requires_selected_tracks() {
    let (image, output) = (TempImage::new(), TempOutput::new());
    let mut options = request(&image, &output, 0, 16);
    options.tracks = vec![false; 3];
    let mixer = MixerState::new(3, 48_000);

    assert!(matches!(
        copy_mix_to_clipboard(&options, &mixer, None),
        Err(ClipboardError::NoSelectedTracks)
    ));
}

#[test]
fn copy_mix_rejects_invalid_edit_ranges() {
    let (image, output) = (TempImage::new(), TempOutput::new());
    let options = request(&image, &output, 8, 8);
    let mixer = MixerState::new(3, 48_000);

    assert!(matches!(
        copy_mix_to_clipboard(&options, &mixer, None),
        Err(ClipboardError::InvalidRange(_))
    ));
}

#[test]
fn copy_mix_prechecks_the_size_before_transfer() {
    let (image, _wamples) = fixture();
    let output = TempOutput::new();
    let mut options = request(&image, &output, 0, u32::MAX);
    options.song_wamples = u32::MAX;
    let mixer = MixerState::new(3, 48_000);

    assert!(matches!(
        copy_mix_to_clipboard(&options, &mixer, None),
        Err(ClipboardError::TooLong)
    ));
    assert!(!output.0.join(CLIPBOARD_FILENAME).exists());
}

#[test]
fn mute_unselected_tracks_does_not_mutate_the_source_mixer() {
    let original = MixerState::new(3, 48_000);
    let copy = mute_unselected_tracks(&original, &[false, true, false]);

    assert!(!original.channels[0].mute);
    assert!(copy.channels[0].mute);
    assert!(!copy.channels[1].mute);
    assert!(copy.channels[2].mute);
}

#[test]
fn copy_mix_writes_stereo_float_with_unselected_tracks_muted() {
    let (image, wamples) = fixture();
    let output = TempOutput::new();
    write_samples(image.0.as_path(), 0, &[0x60_0000; 4]);
    write_samples(image.0.as_path(), 1, &[0x10_0000; 4]);
    write_samples(image.0.as_path(), 2, &[-0x60_0000; 4]);
    let mut options = request(&image, &output, 0, 4);
    options.song_wamples = wamples;
    options.tracks = vec![false, true, false];
    let mut mixer = MixerState::new(3, 48_000);
    mixer.set_bypass(false).unwrap();

    let clipboard = copy_mix_to_clipboard(&options, &mixer, None).unwrap();

    assert_eq!(clipboard.channels, 2);
    let wav = read_pcm_wav_file(&clipboard.path).unwrap();
    assert_eq!(wav.channels, 2);
    assert_eq!(wav.sample_rate, 48_000);
    assert_eq!(wav.bits_per_sample, 32);
    assert_eq!(wav.format, SampleFormat::Float);
    assert_eq!(wav.samples.len(), 4 * 2);
    let expected = 1_048_576.0_f64 * 0.5 * 8_388_607.0 / 8_388_608.0;
    for sample in wav.samples {
        assert!(
            (f64::from(sample) - expected).abs() < 5_000.0,
            "unselected track leaked into mix: {sample}"
        );
    }
    assert!(!mixer.channels[0].mute, "source mixer state was changed");
}

fn clipboard_path_for(output: &TempOutput) -> PathBuf {
    output.0.join(CLIPBOARD_FILENAME)
}
