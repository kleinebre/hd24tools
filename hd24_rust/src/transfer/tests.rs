use super::*;
use crate::format::{
    FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image, finalize_metadata_block,
};
use crate::fst::{AUDIO_BLOCKS_OFFSET, SONG_LENGTH_OFFSET};
use crate::mutation::{create_song, locate_song};
use crate::tests::support::{create_test_image, remove_image_files};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempImage(PathBuf);

impl TempImage {
    fn new() -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24_rust_transfer_{}_{}.h24",
            std::process::id(),
            id
        ));
        remove_image_files(&path);
        Self(path)
    }
}

impl Drop for TempImage {
    fn drop(&mut self) {
        remove_image_files(&self.0);
    }
}

struct TempOutput(PathBuf);

impl TempOutput {
    fn new() -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24_rust_transfer_out_{}_{}",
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

fn fixture(songs: &[(&str, u32, u32)]) -> (TempImage, u32) {
    let image = TempImage::new();
    let wamples = create_test_image(image.0.as_path(), songs, 16);
    (image, wamples)
}

fn set_unbounded_song_length(path: &std::path::Path) {
    let mut source = WordSwapSource::new(open_sector_source(path, OpenMode::ReadWrite).unwrap());
    let mut song = locate_song(&mut source, 1, 1).unwrap();
    let unbounded = u32::MAX.to_be_bytes();
    song.song_buffer[SONG_LENGTH_OFFSET..SONG_LENGTH_OFFSET + 4].copy_from_slice(&unbounded);
    song.song_buffer[AUDIO_BLOCKS_OFFSET..AUDIO_BLOCKS_OFFSET + 4].copy_from_slice(&unbounded);
    song.allocation_buffer[4..8].copy_from_slice(&unbounded);
    finalize_metadata_block(&mut song.song_buffer, song.song_sector).unwrap();
    finalize_metadata_block(&mut song.allocation_buffer, song.allocation_sector).unwrap();
    source
        .write_sectors(song.song_sector as u64, &song.song_buffer)
        .unwrap();
    source
        .write_sectors(song.allocation_sector as u64, &song.allocation_buffer)
        .unwrap();
}

fn test_options(output: &TempOutput) -> CopyOptions {
    CopyOptions {
        output_dir: output.0.clone(),
        format: CopyFormat::Wav16,
        ..CopyOptions::default()
    }
}

#[test]
fn renders_filename_tokens_and_sanitizes_basename() {
    let parts = FilenameParts {
        template: "<vol>/<pn>-<sn>-<p#>-<s#>-<t#>-<time>",
        project_name: "Project: One",
        song_name: "Song?Two",
        volume_name: "Vol\\ume",
        project_number: 2,
        song_number: 3,
        track_number: 4,
        reel_offset: 0,
        timestamp: "20260101",
    };
    let name = render_filename(&parts);

    assert_eq!(name, "Vol_ume_Project_ One-Song_Two-02-03-04-20260101");
}

#[test]
fn falls_back_to_track_for_an_empty_filename() {
    let parts = FilenameParts {
        template: "",
        project_name: "p",
        song_name: "s",
        volume_name: "v",
        project_number: 1,
        song_number: 1,
        track_number: 1,
        reel_offset: 0,
        timestamp: "t",
    };
    assert_eq!(render_filename(&parts), "track");
}

#[test]
fn renders_reel_offset_track_token() {
    let parts = FilenameParts {
        template: "<t#>-<t#+off>",
        project_name: "p",
        song_name: "s",
        volume_name: "v",
        project_number: 1,
        song_number: 1,
        track_number: 3,
        reel_offset: 4,
        timestamp: "t",
    };
    assert_eq!(render_filename(&parts), "03-07");
}

#[test]
fn formats_timestamps_like_the_cpp_engine() {
    assert_eq!(format_timestamp(0), "1970-01-01_00:00:00");
    assert_eq!(format_timestamp(1_700_000_000), "2023-11-14_22:13:20");
}

#[test]
fn parses_copy_format_names() {
    assert_eq!(CopyFormat::from_name("16"), Some(CopyFormat::Wav16));
    assert_eq!(CopyFormat::from_name("wav24"), Some(CopyFormat::Wav24));
    assert_eq!(
        CopyFormat::from_name(" WAV-32-bit "),
        Some(CopyFormat::Wav32)
    );
    assert_eq!(
        CopyFormat::from_name("wav24 stereo"),
        Some(CopyFormat::Wav24Stereo)
    );
    assert_eq!(
        CopyFormat::from_name("aif24-multi"),
        Some(CopyFormat::Aiff24Multi)
    );
    assert_eq!(CopyFormat::from_name("flac"), None);
    assert_eq!(CopyFormat::Aiff24Stereo.name(), "aiff_24_stereo");
    for format in CopyFormat::ALL {
        assert_eq!(CopyFormat::from_name(format.name()), Some(format));
    }
}

#[test]
fn format_descriptions_use_consistent_bit_bracketing() {
    for format in CopyFormat::ALL {
        let description = format.description();
        assert!(
            description.contains(" ("),
            "{description} lacks parentheses"
        );
        assert!(
            description.contains(" bit)"),
            "{description} lacks bit units"
        );
        assert!(!description.contains("-bit"), "{description} uses a hyphen");
    }
}

#[test]
fn exports_only_the_selected_tracks() {
    let (image, wamples) = fixture(&[("Song One", 48_000, 3)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.song = Some(1);
    options.tracks = vec![true, false, true];

    let report = copy_to_pc(image.0.as_path(), &options, false).unwrap();

    assert_eq!(wamples, 16);
    assert_eq!(report.files.len(), 2);
    assert_eq!(
        report.files[0].file_name().unwrap(),
        "Proj Name-Song One-Track01.wav"
    );
    assert_eq!(
        report.files[1].file_name().unwrap(),
        "Proj Name-Song One-Track03.wav"
    );
    assert!(report.bytes > 2 * u64::from(wamples) * 2);
    for path in &report.files {
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 32);
    }
}

#[test]
fn exports_all_songs_in_the_project() {
    let (image, _) = fixture(&[("First", 48_000, 1), ("Second", 48_000, 1)]);
    let output = TempOutput::new();
    let options = test_options(&output);

    let plan = plan_copy(image.0.as_path(), &options).unwrap();
    assert_eq!(plan.len(), 2);
    assert_eq!(
        plan[0].path.file_name().unwrap(),
        "Proj Name-First-Track01.wav"
    );
    assert_eq!(
        plan[1].path.file_name().unwrap(),
        "Proj Name-Second-Track01.wav"
    );

    let report = copy_to_pc(image.0.as_path(), &options, false).unwrap();
    assert_eq!(report.files.len(), 2);
}

#[test]
fn refuses_to_overwrite_existing_files_unless_requested() {
    let (image, _) = fixture(&[("Song", 48_000, 1)]);
    let output = TempOutput::new();
    let options = test_options(&output);
    let target = output.0.join("Proj Name-Song-Track01.wav");
    std::fs::write(&target, b"old").unwrap();

    assert!(matches!(
        copy_to_pc(image.0.as_path(), &options, false),
        Err(TransferError::WouldOverwrite(paths)) if paths == vec![target.clone()]
    ));

    let report = copy_to_pc(image.0.as_path(), &options, true).unwrap();
    assert_eq!(report.files, vec![target]);
    assert!(std::fs::metadata(&report.files[0]).unwrap().len() > 3);
}

#[test]
fn detects_prefixed_split_part_collision() {
    let (image, _) = fixture(&[("Song", 48_000, 1)]);
    let output = TempOutput::new();
    let options = test_options(&output);
    let target = output.0.join("Song01-Proj Name-Song-Track01_part1.wav");
    std::fs::write(&target, b"old").unwrap();

    assert!(matches!(
        copy_to_pc(image.0.as_path(), &options, false),
        Err(TransferError::WouldOverwrite(paths)) if paths == vec![target.clone()]
    ));

    let report = copy_to_pc(image.0.as_path(), &options, true).unwrap();
    assert_eq!(
        report.files,
        vec![output.0.join("Proj Name-Song-Track01.wav")]
    );
    assert!(target.exists());
}

#[test]
fn plans_prefixed_track_names_for_duplicate_song_names() {
    let (image, _) = fixture(&[("Same", 48_000, 1), ("Same", 48_000, 1)]);
    let output = TempOutput::new();
    let options = test_options(&output);

    let plan = plan_copy(image.0.as_path(), &options).unwrap();

    assert_eq!(
        plan[0].path.file_name().unwrap(),
        "Song01-Proj Name-Same-Track01.wav"
    );
    assert_eq!(
        plan[1].path.file_name().unwrap(),
        "Song02-Proj Name-Same-Track01.wav"
    );
}

#[test]
fn does_not_prefix_duplicate_songs_when_template_has_song_number() {
    let (image, _) = fixture(&[("Same", 48_000, 1), ("Same", 48_000, 1)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.filename_format = "<s#>-<sn>-Track<t#>".to_owned();

    let plan = plan_copy(image.0.as_path(), &options).unwrap();

    assert_eq!(plan[0].path.file_name().unwrap(), "01-Same-Track01.wav");
    assert_eq!(plan[1].path.file_name().unwrap(), "02-Same-Track01.wav");
}

#[test]
fn stamps_custom_rate_and_exports_a_wample_range() {
    let (image, _) = fixture(&[("Song", 48_000, 1)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.start_wample = Some(4);
    options.end_wample = Some(10);
    options.sample_rate = Some(96_000);

    let report = copy_to_pc(image.0.as_path(), &options, false).unwrap();
    let bytes = std::fs::read(&report.files[0]).unwrap();

    assert_eq!(&bytes[24..28], &96_000u32.to_le_bytes());
    assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 12);
}

#[test]
fn rejects_invalid_selections_and_ranges() {
    let (image, _) = fixture(&[("Song", 48_000, 1)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);

    options.tracks = vec![false; MAX_TRACKS];
    assert!(matches!(
        copy_to_pc(image.0.as_path(), &options, false),
        Err(TransferError::NoTracksSelected)
    ));

    options = test_options(&output);
    options.project = 2;
    assert!(matches!(
        copy_to_pc(image.0.as_path(), &options, false),
        Err(TransferError::ProjectOutOfRange { .. })
    ));

    options = test_options(&output);
    options.song = Some(2);
    assert!(matches!(
        copy_to_pc(image.0.as_path(), &options, false),
        Err(TransferError::SongOutOfRange { .. })
    ));

    options = test_options(&output);
    options.start_wample = Some(20);
    assert!(matches!(
        copy_to_pc(image.0.as_path(), &options, false),
        Err(TransferError::RangeOutOfRange { .. })
    ));

    options = test_options(&output);
    options.sample_rate = Some(0);
    assert!(matches!(
        copy_to_pc(image.0.as_path(), &options, false),
        Err(TransferError::InvalidSampleRate(0))
    ));

    options = test_options(&output);
    options.output_dir = output.0.join("nested/output");
    let report = copy_to_pc(image.0.as_path(), &options, false).unwrap();
    assert_eq!(report.files.len(), 1);
    assert!(report.files[0].starts_with(&options.output_dir));
}

#[test]
fn plans_split_parts_with_block_aligned_ranges() {
    let (image, _) = fixture(&[("Song", 48_000, 3)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.song = Some(1);
    options.tracks = vec![true, false, false];
    options.autosplit = true;
    options.max_split_bytes = 64;

    let source = open_sector_source(image.0.as_path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let mut context = load_context(&mut fst, &options).unwrap();
    context.superblock.audio_block_sectors = 1;
    context.songs[0].song.wamples = 200;

    let plan = build_plan(&context, &options, "timestamp").unwrap();

    assert_eq!(plan.len(), 4);
    assert_eq!(
        plan[0].path.file_name().unwrap(),
        "Proj Name-Song-Track01_part1.wav"
    );
    assert_eq!(
        plan[1].path.file_name().unwrap(),
        "Proj Name-Song-Track01_part2.wav"
    );
    assert_eq!(
        plan[2].path.file_name().unwrap(),
        "Proj Name-Song-Track01_part3.wav"
    );
    assert_eq!(
        plan[3].path.file_name().unwrap(),
        "Proj Name-Song-Track01_part4.wav"
    );
    assert_eq!((plan[0].start_wample, plan[0].wample_count), (0, 56));
    assert_eq!((plan[1].start_wample, plan[1].wample_count), (56, 56));
    assert_eq!((plan[2].start_wample, plan[2].wample_count), (112, 56));
    assert_eq!((plan[3].start_wample, plan[3].wample_count), (168, 32));
    assert_eq!(plan[0].part, Some(1));
}

#[test]
fn does_not_add_part_suffixes_when_no_split_is_needed() {
    let (image, _) = fixture(&[("Song", 48_000, 1)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.song = Some(1);
    options.max_split_bytes = 1_000_000;

    let plan = plan_copy(image.0.as_path(), &options).unwrap();

    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].part, None);
    assert_eq!(
        plan[0].path.file_name().unwrap(),
        "Proj Name-Song-Track01.wav"
    );
}

#[test]
fn plans_stereo_and_multi_channel_files() {
    let (image, _) = fixture(&[("Song", 48_000, 3)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.song = Some(1);
    options.format = CopyFormat::Wav24Stereo;
    let stereo = plan_copy(image.0.as_path(), &options).unwrap();
    assert_eq!(stereo.len(), 2);
    assert_eq!(stereo[0].kind, OutputKind::Interleaved);
    assert_eq!(stereo[0].channels, 2);
    assert_eq!(stereo[1].channels, 1);

    options.format = CopyFormat::Wav24Multi;
    let multi = plan_copy(image.0.as_path(), &options).unwrap();
    assert_eq!(multi.len(), 1);
    assert_eq!(multi[0].kind, OutputKind::Interleaved);
    assert_eq!(multi[0].channels, 3);
}

#[test]
fn writes_stereo_and_multi_channel_wav_files() {
    let (image, wamples) = fixture(&[("Song", 48_000, 3)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.song = Some(1);
    options.format = CopyFormat::Wav24Stereo;
    options.tracks = vec![true, true, false];

    let stereo = copy_to_pc(image.0.as_path(), &options, false).unwrap();
    let bytes = std::fs::read(&stereo.files[0]).unwrap();
    assert_eq!(u16::from_le_bytes([bytes[22], bytes[23]]), 2);
    assert_eq!(
        u32::from_le_bytes(bytes[40..44].try_into().unwrap()),
        wamples * 2 * 3
    );

    options.format = CopyFormat::Wav24Multi;
    options.tracks = vec![true, true, true];
    let target = output.0.join("Proj Name-Song-Track01.wav");
    let _ = std::fs::remove_file(&target);
    let multi = copy_to_pc(image.0.as_path(), &options, false).unwrap();
    let bytes = std::fs::read(&multi.files[0]).unwrap();
    assert_eq!(u16::from_le_bytes([bytes[22], bytes[23]]), 3);
    assert_eq!(
        u32::from_le_bytes(bytes[40..44].try_into().unwrap()),
        wamples * 3 * 3
    );
}

#[test]
fn writes_aiff_mono_with_big_endian_samples() {
    let (image, wamples) = fixture(&[("Song", 48_000, 1)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.song = Some(1);
    options.format = CopyFormat::Aiff24Mono;

    let report = copy_to_pc(image.0.as_path(), &options, false).unwrap();
    assert_eq!(
        report.files[0].file_name().unwrap(),
        "Proj Name-Song-Track01.aif"
    );
    let bytes = std::fs::read(&report.files[0]).unwrap();
    assert_eq!(&bytes[0..4], b"FORM");
    assert_eq!(&bytes[8..12], b"AIFF");
    assert_eq!(&bytes[12..16], b"COMM");
    assert_eq!(&bytes[38..42], b"SSND");
    assert_eq!(u16::from_be_bytes([bytes[20], bytes[21]]), 1);
    assert_eq!(
        u32::from_be_bytes(bytes[22..26].try_into().unwrap()),
        wamples
    );
    assert_eq!(u16::from_be_bytes([bytes[26], bytes[27]]), 24);
    assert_eq!(
        u32::from_be_bytes(bytes[42..46].try_into().unwrap()),
        wamples * 3 + 8
    );
}

#[test]
fn plans_a_single_mixdown_file_when_mix_is_enabled() {
    let (image, _) = fixture(&[("Song", 48_000, 2)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.mix_left = true;

    let plan = plan_copy(image.0.as_path(), &options).unwrap();

    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].kind, OutputKind::Mixdown);
    assert_eq!(plan[0].path.file_name().unwrap(), "Song_mixdown.wav");
}

#[test]
fn exports_a_float_stereo_mixdown() {
    let (image, _) = fixture(&[("Song", 48_000, 2)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.mix_right = true;
    options.sample_rate = Some(96_000);

    let report = copy_to_pc(image.0.as_path(), &options, false).unwrap();

    assert_eq!(report.files.len(), 1);
    assert_eq!(report.files[0].file_name().unwrap(), "Song_mixdown.wav");
    let bytes = std::fs::read(&report.files[0]).unwrap();
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(u16::from_le_bytes([bytes[20], bytes[21]]), 3);
    assert_eq!(u16::from_le_bytes([bytes[22], bytes[23]]), 2);
    assert_eq!(
        u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
        48_000
    );
    assert_eq!(
        u32::from_le_bytes(bytes[28..32].try_into().unwrap()),
        48_000 * 8
    );
    assert_eq!(u16::from_le_bytes([bytes[32], bytes[33]]), 8);
    assert_eq!(u16::from_le_bytes([bytes[34], bytes[35]]), 32);
    assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 128);
    assert_eq!(bytes.len(), 44 + 128);
}

#[test]
fn mixdown_does_not_require_track_selection() {
    let (image, _) = fixture(&[("Song", 48_000, 2)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.tracks = vec![false; MAX_TRACKS];
    options.mix_left = true;

    let report = copy_to_pc(image.0.as_path(), &options, false).unwrap();

    assert_eq!(report.files.len(), 1);
    assert!(
        report.files[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with("_mixdown.wav")
    );
}

#[test]
fn does_not_read_beyond_allocated_sectors_for_unknown_song_length() {
    let (image, _) = fixture(&[("Long Live", 44_100, 2)]);
    set_unbounded_song_length(image.0.as_path());
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.project = 1;
    options.song = Some(1);
    options.mix_left = true;
    options.start_wample = Some(100);
    options.end_wample = Some(220_600);

    let report = copy_to_pc(image.0.as_path(), &options, false).unwrap();

    assert!(report.files.len() <= 1);
    for path in &report.files {
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
    }
}

#[test]
fn uses_default_split_size() {
    assert_eq!(CopyOptions::default().max_split_bytes, DEFAULT_SPLIT_BYTES);
    assert!(CopyOptions::default().autosplit);
}

#[test]
fn skips_empty_songs_when_copying_a_whole_project() {
    let image = TempImage::new();
    create_smart_hd24_image(
        image.0.as_path(),
        &FormatParams::new(MIN_TOTAL_SECTORS),
        false,
    )
    .unwrap();
    create_song(image.0.as_path(), 1, "Empty", 48_000, 1).unwrap();
    let output = TempOutput::new();
    let options = test_options(&output);

    assert!(matches!(
        copy_to_pc(image.0.as_path(), &options, false),
        Err(TransferError::NoFilesPlanned)
    ));
}

#[test]
fn copy_reports_progress_for_each_written_block() {
    let (image, _) = fixture(&[("Progress", 48_000, 2)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.tracks = vec![true, true];
    let events = RefCell::new(Vec::new());

    let report = copy_to_pc_with_progress(
        image.0.as_path(),
        &options,
        false,
        Some(&|progress| events.borrow_mut().push(*progress)),
        None,
    )
    .unwrap();

    let events = events.borrow();
    assert_eq!(report.files.len(), 2);
    assert!(events.len() >= 2);
    assert!(
        events
            .windows(2)
            .all(|pair| pair[0].completed_bytes <= pair[1].completed_bytes)
    );
    assert_eq!(events.last().map(TransferProgress::percent), Some(100));
}

#[test]
fn pre_cancelled_copy_writes_no_files() {
    let (image, _) = fixture(&[("Cancelled", 48_000, 1)]);
    let output = TempOutput::new();
    let options = test_options(&output);
    let controller = TransferController::new();
    controller.cancel();

    let result =
        copy_to_pc_with_progress(image.0.as_path(), &options, false, None, Some(&controller));

    assert!(matches!(result, Err(TransferError::Cancelled)));
    assert_eq!(std::fs::read_dir(&output.0).unwrap().count(), 0);
}

#[test]
fn copy_stops_when_cancel_is_requested_during_transfer() {
    let (image, _) = fixture(&[("Cancel", 48_000, 2)]);
    let output = TempOutput::new();
    let mut options = test_options(&output);
    options.tracks = vec![true, true];
    let controller = TransferController::new();
    let callbacks = AtomicUsize::new(0);
    let local = &controller;

    let result = copy_to_pc_with_progress(
        image.0.as_path(),
        &options,
        false,
        Some(&|progress| {
            callbacks.fetch_add(1, Ordering::SeqCst);
            if progress.percent() == 50 {
                local.cancel();
            }
        }),
        Some(&controller),
    );

    assert!(matches!(result, Err(TransferError::Cancelled)));
    assert_eq!(callbacks.load(Ordering::SeqCst), 2);
}
