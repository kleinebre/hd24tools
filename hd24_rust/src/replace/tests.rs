use super::*;
use crate::audio::SongAudio;
use crate::format::{
    AUDIO_BLOCK_SECTORS, FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image,
};
use crate::fst::WordSwapSource;
use crate::mutation::{create_song, locate_song, set_song_length, set_song_write_protected};
use crate::pcm::encode_le_sample;
use crate::sector::SectorSource;
use crate::smart::SmartSectorSource;
use crate::wav::WavWriter;
use crate::{
    DriveCatalog, OpenMode, UndoStackSource, flatten_to_base, open_sector_source_plain,
    open_undo_stack,
};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(suffix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "hd24_rust_replace_{suffix}_{}_{id}",
            std::process::id()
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

fn fixture(tracks: u32, wamples: u32) -> TempPath {
    let image = TempPath::new("image.h24");
    let total = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 40;
    create_smart_hd24_image(image.path(), &FormatParams::new(total), false).unwrap();
    let song = create_song(image.path(), 1, "Song", 48_000, tracks).unwrap();
    set_song_length(image.path(), 1, song, wamples, true).unwrap();
    let mut undo = open_undo_stack(image.path(), OpenMode::ReadWrite).unwrap();
    flatten_to_base(&mut undo, image.path()).unwrap();
    image
}

fn pcm_clipboard(path: &Path, channels: u16, rate: u32, samples: &[i32]) {
    let mut bytes = Vec::with_capacity(samples.len() * 3);
    for value in samples {
        let mut buffer = [0u8; 4];
        assert!(encode_le_sample(*value, 24, &mut buffer));
        bytes.extend_from_slice(&buffer[..3]);
    }
    let mut writer = WavWriter::new(File::create(path).unwrap(), channels, rate, 24).unwrap();
    writer.write_pcm(&bytes).unwrap();
    writer.finish().unwrap();
}

fn float_clipboard(path: &Path, channels: u16, rate: u32, frames: &[f32]) {
    let mut writer = WavWriter::new_float(File::create(path).unwrap(), channels, rate).unwrap();
    writer.write_f32_frames(frames).unwrap();
    writer.finish().unwrap();
}

fn request(
    _image: &TempPath,
    clipboard: &TempPath,
    tracks: &[u32],
    cursor: u32,
    channels: u16,
    crossfade: bool,
) -> ReplaceRequest {
    ReplaceRequest {
        project: 1,
        song: 1,
        tracks: tracks.to_vec(),
        start_wample: cursor,
        clipboard: clipboard.0.clone(),
        clipboard_channels: channels,
        crossfade,
    }
}

fn with_audio<T>(
    image: &TempPath,
    write: bool,
    action: impl FnOnce(&SongAudio, &mut WordSwapSource<Box<dyn SectorSource>>) -> T,
) -> T {
    let mode = if write {
        OpenMode::ReadWrite
    } else {
        OpenMode::ReadOnly
    };
    let source = open_sector_source_plain(image.path(), mode).unwrap();
    let mut fst = WordSwapSource::new(source);
    let located = locate_song(&mut fst, 1, 1).unwrap();
    let audio = SongAudio::new(
        located.superblock,
        located.song.clone(),
        located.allocation.clone(),
    )
    .unwrap();
    action(&audio, &mut fst)
}

fn write_track(image: &TempPath, track: u32, start: u32, values: &[i32]) {
    with_audio(image, true, |audio, fst| {
        audio
            .write_track_wamples(fst.inner_mut(), track, start, values)
            .unwrap();
    });
}

fn read_track(image: &TempPath, track: u32, start: u32, count: u32) -> Vec<i32> {
    with_audio(image, false, |audio, fst| {
        audio
            .read_track_samples(fst.inner_mut(), track, start, count)
            .unwrap()
    })
}

fn song_wamples(image: &TempPath) -> u32 {
    let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
    *catalog.projects[0].songs[0]
        .locate_point_wamples
        .last()
        .unwrap()
}

#[test]
fn replace_maps_clipboard_channels_to_selected_tracks() {
    let image = fixture(4, 16);
    let clipboard = TempPath::new("map.wav");
    pcm_clipboard(
        clipboard.path(),
        2,
        48_000,
        &[101, 201, 102, 202, 103, 203, 104, 204],
    );
    for track in 0..4 {
        write_track(&image, track, 4, &[7, 7, 7, 7]);
    }
    let request = request(&image, &clipboard, &[0, 1, 2, 3], 4, 2, false);
    let mut source = open_sector_source_plain(image.path(), OpenMode::ReadWrite).unwrap();

    let written = replace_clipboard_on_source(&mut source, &request).unwrap();
    drop(source);

    assert_eq!(written, 4);
    assert_eq!(read_track(&image, 0, 4, 4), vec![101, 102, 103, 104]);
    assert_eq!(read_track(&image, 1, 4, 4), vec![201, 202, 203, 204]);
    assert_eq!(read_track(&image, 2, 4, 4), vec![101, 102, 103, 104]);
    assert_eq!(read_track(&image, 3, 4, 4), vec![201, 202, 203, 204]);
    assert_eq!(read_track(&image, 0, 0, 4), vec![0, 0, 0, 0]);
}

#[test]
fn replace_extends_song_and_silences_the_gap() {
    let image = fixture(2, 8);
    let clipboard = TempPath::new("extend.wav");
    pcm_clipboard(
        clipboard.path(),
        2,
        48_000,
        &[500, 600, 501, 601, 502, 602, 503, 603],
    );
    write_track(&image, 0, 0, &[100; 8]);
    write_track(&image, 1, 0, &[200; 8]);
    let request = request(&image, &clipboard, &[0, 1], 12, 2, false);
    let mut source = open_sector_source_plain(image.path(), OpenMode::ReadWrite).unwrap();

    replace_clipboard_on_source(&mut source, &request).unwrap();
    drop(source);

    assert_eq!(song_wamples(&image), 16);
    assert_eq!(read_track(&image, 0, 8, 4), vec![0, 0, 0, 0]);
    assert_eq!(read_track(&image, 1, 8, 4), vec![0, 0, 0, 0]);
    assert_eq!(read_track(&image, 0, 12, 4), vec![500, 501, 502, 503]);
    assert_eq!(read_track(&image, 1, 12, 4), vec![600, 601, 602, 603]);
}

#[test]
fn replace_undo_restores_the_original_audio() {
    let image = fixture(1, 16);
    let clipboard = TempPath::new("undo.wav");
    pcm_clipboard(clipboard.path(), 1, 48_000, &[99, 99, 99, 99]);
    write_track(&image, 0, 0, &[11; 16]);
    let request = request(&image, &clipboard, &[0], 4, 1, false);
    let base = open_sector_source_plain(image.path(), OpenMode::ReadOnly).unwrap();
    let sectors = u32::try_from(base.sector_count()).unwrap();
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let overlay = TempPath::new("overlay.h24");
    let layer = SmartSectorSource::create(overlay.path(), sectors).unwrap();
    undo.push_named_overlay("Replace audio", layer).unwrap();

    replace_clipboard_on_source(&mut undo, &request).unwrap();
    assert!(undo.has_pending_changes());
    assert_eq!(undo.undo_label(), Some("Replace audio"));
    assert!(undo.undo());

    with_audio_stack(&mut undo, |audio, fst| {
        assert_eq!(
            audio.read_track_samples(fst.inner_mut(), 0, 4, 4).unwrap(),
            vec![11, 11, 11, 11]
        );
    });
    assert!(undo.can_redo());
}

fn with_audio_stack<T>(
    undo: &mut UndoStackSource<Box<dyn SectorSource>>,
    action: impl FnOnce(
        &SongAudio,
        &mut WordSwapSource<&mut UndoStackSource<Box<dyn SectorSource>>>,
    ) -> T,
) -> T {
    let mut fst = WordSwapSource::new(undo);
    let located = locate_song(&mut fst, 1, 1).unwrap();
    let audio = SongAudio::new(
        located.superblock,
        located.song.clone(),
        located.allocation.clone(),
    )
    .unwrap();
    action(&audio, &mut fst)
}

#[test]
fn replace_accepts_float_clipboard_and_normalizes_to_24_bit() {
    let image = fixture(1, 8);
    let clipboard = TempPath::new("float.wav");
    float_clipboard(clipboard.path(), 1, 48_000, &[0.0, 1.0, -1.0, 0.5]);
    let request = request(&image, &clipboard, &[0], 0, 1, false);
    let mut source = open_sector_source_plain(image.path(), OpenMode::ReadWrite).unwrap();

    replace_clipboard_on_source(&mut source, &request).unwrap();
    drop(source);

    let actual = read_track(&image, 0, 0, 4);
    assert_eq!(actual[0], 0);
    assert_eq!(actual[1], 8_388_607);
    assert_eq!(actual[2], -8_388_607);
    assert!((actual[3] - 4_194_303).abs() <= 1);
}

#[test]
fn replace_crossfades_only_inside_the_pasted_region() {
    assert_eq!(crossfade_wamples(48_000, 1), 480);
    assert_eq!(crossfade_wamples(48_000, 2), 240);
    let image = fixture(1, 1_200);
    let clipboard = TempPath::new("fade.wav");
    pcm_clipboard(clipboard.path(), 1, 48_000, &vec![1_000; 1_000]);
    let request = request(&image, &clipboard, &[0], 100, 1, true);
    let mut source = open_sector_source_plain(image.path(), OpenMode::ReadWrite).unwrap();

    replace_clipboard_on_source(&mut source, &request).unwrap();
    drop(source);

    let actual = read_track(&image, 0, 100, 1_000);
    assert_eq!(actual[0], 0);
    assert!((actual[240] - 500).abs() <= 2);
    assert_eq!(actual[479], 1_000);
    assert_eq!(actual[500], 1_000);
    assert_eq!(actual[999], 0);
}

#[test]
fn replace_validates_selection_clipboard_rate_and_media() {
    let image = fixture(2, 16);
    let clipboard = TempPath::new("validate.wav");
    pcm_clipboard(clipboard.path(), 2, 48_000, &[1, 2, 3, 4]);
    let mut source = open_sector_source_plain(image.path(), OpenMode::ReadWrite).unwrap();

    let empty = request(&image, &clipboard, &[], 0, 2, false);
    assert!(matches!(
        replace_clipboard_on_source(&mut source, &empty),
        Err(ReplaceError::NoSelectedTracks)
    ));

    let mismatch = request(&image, &clipboard, &[0, 1, 2], 0, 2, false);
    assert!(matches!(
        replace_clipboard_on_source(&mut source, &mismatch),
        Err(ReplaceError::ChannelMismatch {
            tracks: 3,
            channels: 2
        })
    ));

    let mut rate = request(&image, &clipboard, &[0, 1], 0, 2, false);
    rate.clipboard = clipboard.0.clone();
    pcm_clipboard(clipboard.path(), 2, 44_100, &[1, 2, 3, 4]);
    assert!(matches!(
        replace_clipboard_on_source(&mut source, &rate),
        Err(ReplaceError::RateMismatch {
            clipboard: 44_100,
            song: 48_000
        })
    ));

    let invalid = TempPath::new("invalid.wav");
    std::fs::write(invalid.path(), b"not a wav").unwrap();
    let mut request = request(&image, &invalid, &[0, 1], 0, 2, false);
    assert!(matches!(
        replace_clipboard_on_source(&mut source, &request),
        Err(ReplaceError::InvalidClipboard(_))
    ));
    let missing = TempPath::new("missing.wav");
    request.clipboard = missing.path().to_path_buf();
    assert!(matches!(
        replace_clipboard_on_source(&mut source, &request),
        Err(ReplaceError::NoClipboard)
    ));
}

#[test]
fn replace_rejects_read_only_sources_and_write_protected_songs() {
    let image = fixture(1, 16);
    let clipboard = TempPath::new("guard.wav");
    pcm_clipboard(clipboard.path(), 1, 48_000, &[5, 5, 5, 5]);
    let request = request(&image, &clipboard, &[0], 0, 1, false);
    let mut read_only = open_sector_source_plain(image.path(), OpenMode::ReadOnly).unwrap();
    assert!(matches!(
        replace_clipboard_on_source(&mut read_only, &request),
        Err(ReplaceError::ReadOnly)
    ));
    drop(read_only);

    set_song_write_protected(image.path(), 1, 1, true).unwrap();
    let mut source = crate::open_sector_source(image.path(), OpenMode::ReadWrite).unwrap();
    assert!(matches!(
        replace_clipboard_on_source(&mut source, &request),
        Err(ReplaceError::WriteProtected)
    ));
}

#[test]
fn replace_writes_to_newly_created_undo_layer() {
    let image = fixture(1, 16);
    write_track(&image, 0, 4, &[100, 100, 100, 100]);
    let clipboard = TempPath::new("overlay.wav");
    pcm_clipboard(clipboard.path(), 1, 48_000, &[1000, 1000, 1000, 1000]);
    let request = request(&image, &clipboard, &[0], 4, 1, false);

    let mut undo = open_undo_stack(image.path(), OpenMode::ReadWrite).unwrap();
    let before = undo.active_layers();
    replace_clipboard_on_source(&mut undo, &request).unwrap();
    assert_eq!(undo.active_layers(), before);

    let (audio, mut source) = SongAudio::open(image.path(), 1, 1).unwrap();
    let replaced = audio
        .read_track_samples(source.inner_mut(), 0, 4, 4)
        .unwrap();
    assert_eq!(replaced, vec![1000, 1000, 1000, 1000]);
    drop(source);
    drop(audio);

    let (audio, mut source) = with_audio_read_only(&image);
    let base = audio
        .read_track_samples(source.inner_mut(), 0, 4, 4)
        .unwrap();
    assert_eq!(base, vec![100, 100, 100, 100]);
}

#[test]
fn replace_reports_progress_per_track() {
    let image = fixture(2, 16);
    let clipboard = TempPath::new("progress.wav");
    pcm_clipboard(clipboard.path(), 2, 48_000, &[1, 2, 3, 4]);
    let request = request(&image, &clipboard, &[0, 1], 0, 2, false);
    let mut undo = open_undo_stack(image.path(), OpenMode::ReadWrite).unwrap();
    let mut progress = Vec::new();

    let written = replace_clipboard_on_source_with_progress(
        &mut undo,
        &request,
        Some(|value: &TransferProgress| progress.push(value.percent())),
    )
    .unwrap();

    assert_eq!(written, 2);
    assert_eq!(progress, vec![0, 50, 100]);
}

#[test]
fn replace_reports_progress_while_writing_one_track() {
    let image = fixture(2, 16);
    let clipboard = TempPath::new("single_progress.wav");
    let samples: Vec<i32> = (0..20_000).map(|value| (value % 1_000) - 500).collect();
    pcm_clipboard(clipboard.path(), 2, 48_000, &samples);
    let request = request(&image, &clipboard, &[0, 1], 0, 2, false);
    let mut undo = open_undo_stack(image.path(), OpenMode::ReadWrite).unwrap();
    let mut progress = Vec::new();

    let written = replace_clipboard_on_source_with_progress(
        &mut undo,
        &request,
        Some(|value: &TransferProgress| progress.push(value.percent())),
    )
    .unwrap();

    assert_eq!(written, 2);
    assert_eq!(progress.first(), Some(&0));
    assert_eq!(progress.last(), Some(&100));
    assert!(
        progress.len() >= 5,
        "expected progress during the write, got {progress:?}"
    );
}

fn with_audio_read_only(image: &TempPath) -> (SongAudio, WordSwapSource<Box<dyn SectorSource>>) {
    let source = open_sector_source_plain(image.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let located = locate_song(&mut fst, 1, 1).unwrap();
    let audio = SongAudio::new(
        located.superblock,
        located.song.clone(),
        located.allocation.clone(),
    )
    .unwrap();
    (audio, fst)
}
