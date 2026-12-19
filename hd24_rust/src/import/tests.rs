use super::*;
use crate::aiff::AiffWriter;
use crate::audio::SongAudio;
use crate::format::{AUDIO_BLOCK_SECTORS, MIN_TOTAL_SECTORS, create_smart_hd24_image};
use crate::fst::{DriveInfo, ProjectInfo, SongEntry, Superblock, WordSwapSource};
use crate::mutation::{create_song, set_song_length_on_source};
use crate::smpte::{FrameRate, LtcGenerator, Timecode};
use crate::wav::WavWriter;
use crate::{OpenMode, open_sector_source};
use std::cell::RefCell;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "hd24_rust_{prefix}_{}_{}.h24",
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

fn le_i24(value: i32) -> Vec<u8> {
    let value = value as u32 & 0x00ff_ffff;
    vec![value as u8, (value >> 8) as u8, (value >> 16) as u8]
}

fn be_i24(value: i32) -> Vec<u8> {
    let value = value as u32 & 0x00ff_ffff;
    vec![(value >> 16) as u8, (value >> 8) as u8, value as u8]
}

fn pcm_wav(channels: u16, bits: u16, rate: u32, pcm: &[u8]) -> TempPath {
    let path = TempPath::new("import_wav");
    let mut wav = WavWriter::new(File::create(path.path()).unwrap(), channels, rate, bits).unwrap();
    wav.write_pcm(pcm).unwrap();
    wav.finish().unwrap();
    path
}

fn empty_image() -> TempPath {
    let path = TempPath::new("import_image");
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
    create_smart_hd24_image(path.path(), &crate::FormatParams::new(total_sectors), false).unwrap();
    path
}

fn read_track_samples(path: &Path, track: u32, count: u32) -> Vec<u8> {
    let source = open_sector_source(path, OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    let drive = DriveInfo::read(&mut fst).unwrap();
    let project_sector = drive
        .project_sectors(superblock.max_projects)
        .next()
        .unwrap();
    let project = ProjectInfo::read(&mut fst, project_sector).unwrap();
    let song_sector = project
        .song_sectors(superblock.max_songs_per_project)
        .next()
        .unwrap();
    let song = SongEntry::read(&mut fst, song_sector).unwrap();
    let allocation = superblock
        .read_file_allocation(&mut fst, song_sector)
        .unwrap();
    let audio = SongAudio::new(superblock, song, allocation).unwrap();
    audio
        .read_track_wamples(fst.inner_mut(), track, 0, count)
        .unwrap()
}

fn options(wav: &TempPath) -> ImportWavOptions {
    ImportWavOptions {
        project_index: 1,
        song_index: 1,
        track: 0,
        source: wav.path().to_path_buf(),
        source_channel: None,
        allow_overwrite: true,
    }
}

#[test]
fn imports_mono_wav_into_one_track_and_preserves_other_tracks() {
    let image = empty_image();
    create_song(image.path(), 1, "Import", 48_000, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(11));
    pcm.extend(le_i24(22));
    pcm.extend(le_i24(33));
    let wav = pcm_wav(1, 24, 48_000, &pcm);

    let length = import_wav_to_track(image.path(), options(&wav)).unwrap();

    assert_eq!(length, 3);
    assert_eq!(
        read_track_samples(image.path(), 0, 3),
        [0, 0, 11, 0, 0, 22, 0, 0, 33]
    );
    assert_eq!(read_track_samples(image.path(), 1, 3), [0u8; 9]);
}

#[test]
fn imports_short_wav_into_longer_song_without_shrinking() {
    let image = empty_image();
    create_song(image.path(), 1, "LongSong", 48_000, 2).unwrap();
    let mut source =
        WordSwapSource::new(open_sector_source(image.path(), OpenMode::ReadWrite).unwrap());
    set_song_length_on_source(&mut source, 1, 1, 40, true).unwrap();
    drop(source);

    let mut pcm = Vec::new();
    pcm.extend(le_i24(1));
    pcm.extend(le_i24(2));
    pcm.extend(le_i24(3));
    let wav = pcm_wav(1, 24, 48_000, &pcm);

    let length = import_wav_to_track(image.path(), options(&wav)).unwrap();

    assert_eq!(length, 40);
    let mut fst =
        WordSwapSource::new(open_sector_source(image.path(), OpenMode::ReadOnly).unwrap());
    let song = crate::mutation::locate_song(&mut fst, 1, 1).unwrap();
    assert_eq!(song.song.wamples, 40);
    assert_eq!(
        read_track_samples(image.path(), 0, 5),
        [0, 0, 1, 0, 0, 2, 0, 0, 3, 0, 0, 0, 0, 0, 0]
    );
}

#[test]
fn mixes_stereo_wav_to_mono_track() {
    let image = empty_image();
    create_song(image.path(), 1, "Mix", 48_000, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(10));
    pcm.extend(le_i24(20));
    pcm.extend(le_i24(30));
    pcm.extend(le_i24(40));
    let wav = pcm_wav(2, 24, 48_000, &pcm);

    import_wav_to_track(image.path(), options(&wav)).unwrap();

    assert_eq!(read_track_samples(image.path(), 0, 2), [0, 0, 15, 0, 0, 35]);
}

#[test]
fn selects_one_channel_from_multichannel_wav() {
    let image = empty_image();
    create_song(image.path(), 1, "Channel", 48_000, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(10));
    pcm.extend(le_i24(20));
    pcm.extend(le_i24(30));
    pcm.extend(le_i24(40));
    let wav = pcm_wav(2, 24, 48_000, &pcm);
    let mut opts = options(&wav);
    opts.source_channel = Some(2);

    import_wav_to_track(image.path(), opts).unwrap();

    assert_eq!(read_track_samples(image.path(), 0, 2), [0, 0, 20, 0, 0, 40]);
}

#[test]
fn warns_about_rate_mismatch_and_imports_without_resampling() {
    let image = empty_image();
    create_song(image.path(), 1, "Rate", 44_100, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(1));
    pcm.extend(le_i24(2));
    let wav = pcm_wav(1, 24, 48_000, &pcm);
    let seen = RefCell::new(Vec::new());

    let length = import_wav_to_track_with_warnings(
        image.path(),
        options(&wav),
        Some(&|warning: &ImportWarning| {
            seen.borrow_mut().push(warning.clone());
            true
        }),
    )
    .unwrap();

    assert_eq!(length, 2);
    let warnings = seen.borrow();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].title, "Source sample rate differs");
    assert!(warnings[0].message.contains("48000"));
    assert!(warnings[0].message.contains("44100"));
    assert!(warnings[0].cause.contains("different sample rate"));
    assert!(warnings[0].consequence.contains("No resampling"));
    assert!(warnings[0].dialog_text().contains("Cause:"));
    assert_eq!(read_track_samples(image.path(), 0, 2), [0, 0, 1, 0, 0, 2]);
}

#[test]
fn cancelling_a_rate_warning_leaves_the_song_empty() {
    let image = empty_image();
    create_song(image.path(), 1, "Rate Cancel", 44_100, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(1));
    let wav = pcm_wav(1, 24, 48_000, &pcm);

    let result = import_wav_to_track_with_warnings(image.path(), options(&wav), Some(&|_| false));

    assert!(matches!(result, Err(ImportError::Cancelled)));
    let (song, _) = first_song(image.path());
    assert_eq!(song.wamples, 0);
}

#[test]
fn warns_about_non_24_bit_source_and_converts_samples() {
    let image = empty_image();
    create_song(image.path(), 1, "Bits", 48_000, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(1000i16.to_le_bytes());
    let wav = pcm_wav(1, 16, 48_000, &pcm);
    let seen = RefCell::new(Vec::new());

    import_wav_to_track_with_warnings(
        image.path(),
        options(&wav),
        Some(&|warning: &ImportWarning| {
            seen.borrow_mut().push(warning.clone());
            true
        }),
    )
    .unwrap();

    let warnings = seen.borrow();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].title, "Source bit depth differs");
    assert!(warnings[0].message.contains("16-bit"));
    assert!(warnings[0].consequence.contains("8 bits"));
    assert_eq!(read_track_samples(image.path(), 0, 1), be_i24(1000 << 8));
}

#[test]
fn warns_when_multiple_source_channels_are_mixed_to_mono() {
    let image = empty_image();
    create_song(image.path(), 1, "Channels", 48_000, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(10));
    pcm.extend(le_i24(20));
    let wav = pcm_wav(2, 24, 48_000, &pcm);
    let seen = RefCell::new(Vec::new());

    import_wav_to_track_with_warnings(
        image.path(),
        options(&wav),
        Some(&|warning: &ImportWarning| {
            seen.borrow_mut().push(warning.clone());
            true
        }),
    )
    .unwrap();

    let warnings = seen.borrow();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].title, "Source has multiple channels");
    assert!(warnings[0].message.contains("2 channels"));
    assert_eq!(read_track_samples(image.path(), 0, 1), be_i24(15));
}

#[test]
fn imports_aiff_into_one_track() {
    let image = empty_image();
    create_song(image.path(), 1, "AIFF", 48_000, 2).unwrap();
    let aiff = TempPath::new("import_aiff");
    let mut writer = AiffWriter::new(File::create(aiff.path()).unwrap(), 1, 48_000).unwrap();
    writer.write_be24(&[0, 0, 1, 0, 0, 2]).unwrap();
    writer.finish().unwrap();
    let seen = RefCell::new(Vec::new());

    let length = import_wav_to_track_with_warnings(
        image.path(),
        options(&aiff),
        Some(&|warning: &ImportWarning| {
            seen.borrow_mut().push(warning.clone());
            true
        }),
    )
    .unwrap();

    assert_eq!(length, 2);
    assert!(seen.borrow().is_empty());
    assert_eq!(read_track_samples(image.path(), 0, 2), [0, 0, 1, 0, 0, 2]);
}

#[test]
fn rejects_non_empty_song_without_overwrite_permission() {
    let image = empty_image();
    create_song(image.path(), 1, "Existing", 48_000, 2).unwrap();
    crate::set_song_length(image.path(), 1, 1, 1, true).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(1));
    let wav = pcm_wav(1, 24, 48_000, &pcm);
    let mut opts = options(&wav);
    opts.allow_overwrite = false;

    assert!(matches!(
        import_wav_to_track(image.path(), opts),
        Err(ImportError::NonEmptySong)
    ));
}

#[test]
fn rejects_read_only_import_sources() {
    let image = empty_image();
    create_song(image.path(), 1, "ReadOnly", 48_000, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(1));
    let wav = pcm_wav(1, 24, 48_000, &pcm);
    let source = open_sector_source(image.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);

    assert!(matches!(
        import_wav_to_track_on_source(&mut fst, &options(&wav)),
        Err(ImportError::ReadOnly)
    ));
}

#[test]
fn imports_high_rate_wav_as_interlaced_wamples() {
    let image = empty_image();
    create_song(image.path(), 1, "High Rate Import", 96_000, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(1));
    pcm.extend(le_i24(2));
    pcm.extend(le_i24(3));
    pcm.extend(le_i24(4));
    let wav = pcm_wav(1, 24, 96_000, &pcm);

    assert_eq!(import_wav_to_track(image.path(), options(&wav)).unwrap(), 2);
    assert_eq!(
        read_track_samples(image.path(), 0, 2),
        [0, 0, 1, 0, 0, 2, 0, 0, 3, 0, 0, 4]
    );
}

#[test]
fn rejects_source_channel_out_of_range() {
    let image = empty_image();
    create_song(image.path(), 1, "Bad Channel", 48_000, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(1));
    pcm.extend(le_i24(2));
    let wav = pcm_wav(2, 24, 48_000, &pcm);
    let mut opts = options(&wav);
    opts.source_channel = Some(3);

    assert!(matches!(
        import_wav_to_track(image.path(), opts),
        Err(ImportError::SourceChannelOutOfRange {
            channel: 3,
            channels: 2
        })
    ));
}

#[test]
fn rejects_track_out_of_range() {
    let image = empty_image();
    create_song(image.path(), 1, "Bad Track", 48_000, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(1));
    let wav = pcm_wav(1, 24, 48_000, &pcm);
    let mut opts = options(&wav);
    opts.track = 2;

    assert!(matches!(
        import_wav_to_track(image.path(), opts),
        Err(ImportError::TrackOutOfRange {
            track: 2,
            tracks: 2
        })
    ));
}

#[test]
fn erases_selected_track_and_preserves_others() {
    let image = empty_image();
    create_song(image.path(), 1, "Erase", 48_000, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(11));
    pcm.extend(le_i24(22));
    let wav = pcm_wav(1, 24, 48_000, &pcm);
    let mut opts = options(&wav);
    opts.track = 1;
    import_wav_to_track(image.path(), opts).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(33));
    pcm.extend(le_i24(44));
    let wav = pcm_wav(1, 24, 48_000, &pcm);
    import_wav_to_track(image.path(), options(&wav)).unwrap();

    erase_track(image.path(), 1, 1, 0).unwrap();

    assert_eq!(read_track_samples(image.path(), 0, 2), [0u8; 6]);
    assert_eq!(read_track_samples(image.path(), 1, 2), [0, 0, 11, 0, 0, 22]);
}

#[test]
fn silences_only_the_requested_wample_range() {
    let image = empty_image();
    create_song(image.path(), 1, "Silence", 48_000, 2).unwrap();
    let mut pcm = Vec::new();
    pcm.extend(le_i24(11));
    pcm.extend(le_i24(22));
    pcm.extend(le_i24(33));
    let wav = pcm_wav(1, 24, 48_000, &pcm);
    import_wav_to_track(image.path(), options(&wav)).unwrap();

    silence_track_wamples(image.path(), 1, 1, 0, 1, 1).unwrap();

    assert_eq!(
        read_track_samples(image.path(), 0, 3),
        [0, 0, 11, 0, 0, 0, 0, 0, 33]
    );
}

#[test]
fn stripes_ltc_onto_track_without_source_files() {
    let image = empty_image();
    create_song(image.path(), 1, "Stripe", 48_000, 2).unwrap();
    let mut source =
        WordSwapSource::new(open_sector_source(image.path(), OpenMode::ReadWrite).unwrap());
    set_song_length_on_source(&mut source, 1, 1, 40, true).unwrap();

    stripe_smpte_track(image.path(), 1, 1, 0).unwrap();

    let expected: Vec<u8> = LtcGenerator::new(48_000, FrameRate::Fps30)
        .unwrap()
        .take(2)
        .flat_map(be_i24)
        .collect();
    assert_eq!(read_track_samples(image.path(), 0, 2), expected);
    assert_eq!(read_track_samples(image.path(), 1, 2), [0u8; 6]);
}

#[test]
fn stripes_ltc_from_the_requested_start_timecode() {
    let image = empty_image();
    create_song(image.path(), 1, "Stripe Offset", 48_000, 2).unwrap();
    let mut source =
        WordSwapSource::new(open_sector_source(image.path(), OpenMode::ReadWrite).unwrap());
    set_song_length_on_source(&mut source, 1, 1, 40, true).unwrap();

    let start = Timecode::new(0, 0, 1, 0).unwrap();
    stripe_smpte_track_with_timecode(image.path(), 1, 1, 0, start).unwrap();

    let expected: Vec<u8> = LtcGenerator::with_start_timecode(48_000, FrameRate::Fps30, start)
        .unwrap()
        .take(2)
        .flat_map(be_i24)
        .collect();
    assert_eq!(read_track_samples(image.path(), 0, 2), expected);
}

#[test]
fn stripe_rejects_an_empty_song() {
    let image = empty_image();
    create_song(image.path(), 1, "Empty Stripe", 48_000, 2).unwrap();

    assert!(matches!(
        stripe_smpte_track(image.path(), 1, 1, 0),
        Err(ImportError::InvalidMetadata("song has no audio length"))
    ));
}

#[test]
fn rejects_track_actions_on_read_only_sources() {
    let image = empty_image();
    create_song(image.path(), 1, "ReadOnly Action", 48_000, 2).unwrap();
    let source = open_sector_source(image.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);

    assert!(matches!(
        erase_track_on_source(&mut fst, 1, 1, 0),
        Err(ImportError::ReadOnly)
    ));
}

#[test]
fn rejects_invalid_silence_ranges() {
    let image = empty_image();
    create_song(image.path(), 1, "Bad Silence", 48_000, 2).unwrap();

    assert!(matches!(
        silence_track_wamples(image.path(), 1, 1, 2, 0, 1),
        Err(ImportError::TrackOutOfRange {
            track: 2,
            tracks: 2
        })
    ));
    assert!(matches!(
        silence_track_wamples(image.path(), 1, 1, 0, 0, 1),
        Err(ImportError::Audio(AudioError::RangeOutOfRange { .. }))
    ));
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24_rust_batch_{tag}_{}_{}",
            std::process::id(),
            id
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_pcm_wav(path: &Path, channels: u16, rate: u32, bits: u16, pcm: &[u8]) {
    let mut wav = WavWriter::new(File::create(path).unwrap(), channels, rate, bits).unwrap();
    wav.write_pcm(pcm).unwrap();
    wav.finish().unwrap();
}

fn write_track_list(path: &Path, sources: &[PathBuf]) {
    let mut text = String::from("# generated by test\n\n");
    for source in sources {
        text.push_str(&source.to_string_lossy());
        text.push('\n');
    }
    std::fs::write(path, text).unwrap();
}

fn long_name(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn first_song(path: &Path) -> (SongEntry, Superblock) {
    let source = open_sector_source(path, OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    let drive = DriveInfo::read(&mut fst).unwrap();
    let project_sector = drive
        .project_sectors(superblock.max_projects)
        .next()
        .unwrap();
    let project = ProjectInfo::read(&mut fst, project_sector).unwrap();
    let song_sector = project
        .song_sectors(superblock.max_songs_per_project)
        .next()
        .unwrap();
    (SongEntry::read(&mut fst, song_sector).unwrap(), superblock)
}

fn batch_options(image: &Path, sources: Vec<PathBuf>, tracks: u32) -> ImportListOptions {
    ImportListOptions {
        image: image.to_path_buf(),
        volume_name: "Example".to_owned(),
        project_name: "Weekend".to_owned(),
        song_name: "weekend_v1".to_owned(),
        sample_rate: 48_000,
        logical_tracks: tracks,
        copies: 2,
        sources,
        source_channel: None,
        overwrite: false,
    }
}

#[test]
fn reads_track_list_ignoring_comments_and_blank_lines() {
    let dir = TempDir::new("list");
    let first = dir.path().join("first track.wav");
    let second = dir.path().join("second track.wav");
    let list = dir.path().join("tracks.txt");
    write_track_list(&list, &[first.clone(), second.clone()]);

    assert_eq!(read_track_list(&list).unwrap(), vec![first, second]);
}

#[test]
fn estimates_sectors_for_16_track_44k_song_with_four_copies() {
    let sectors = estimate_sectors(3_985_408, 16, 44_100, 4).unwrap();

    assert_eq!(sectors, 2_850_412);
    let geometry = crate::geometry_for(sectors).unwrap();
    assert_eq!(geometry.audio_blocks_per_cluster, 1);
    assert_eq!(geometry.free_clusters, 1_300);
}

#[test]
fn estimate_rounds_up_to_a_whole_audio_block() {
    let narrow = estimate_sectors(1, 24, 48_000, 1).unwrap();
    let wide = estimate_sectors(8_192, 24, 48_000, 1).unwrap();

    assert_eq!(narrow, wide);
    assert_eq!(
        estimate_sectors(8_193, 24, 48_000, 1).unwrap() - narrow,
        AUDIO_BLOCK_SECTORS
    );
}

#[test]
fn rejects_more_sources_than_song_tracks() {
    let options = batch_options(
        Path::new("/tmp/unused.h24"),
        vec![PathBuf::from("a.wav"), PathBuf::from("b.wav")],
        1,
    );

    assert!(matches!(
        import_track_list(&options),
        Err(ImportError::TooManySources {
            sources: 2,
            tracks: 1
        })
    ));
}

#[test]
fn imports_track_list_into_a_new_smart_image() {
    let dir = TempDir::new("import");
    let first = dir.path().join("first.wav");
    let second = dir.path().join("second.wav");
    let list = dir.path().join("tracks.txt");
    let mut pcm = Vec::new();
    for frame in [(10i16, 20i16), (30, 41)] {
        pcm.extend(frame.0.to_le_bytes());
        pcm.extend(frame.1.to_le_bytes());
    }
    write_pcm_wav(&first, 2, 48_000, 16, &pcm);
    pcm.clear();
    for frame in [(50i16, 61i16), (70, 80)] {
        pcm.extend(frame.0.to_le_bytes());
        pcm.extend(frame.1.to_le_bytes());
    }
    write_pcm_wav(&second, 2, 48_000, 16, &pcm);
    let sources = vec![first, second];
    write_track_list(&list, &sources);
    let image = dir.path().join("weekend.h24");
    let options = batch_options(&image, read_track_list(&list).unwrap(), 2);

    let report = import_track_list(&options).unwrap();

    assert_eq!(report.imported_tracks, 2);
    assert_eq!(report.max_wamples, 2);
    assert_eq!(report.song_length, 2);
    let (song, _) = first_song(&image);
    assert_eq!(long_name(&song.long_name), "weekend_v1");
    assert_eq!(song.sample_rate, 48_000);
    assert_eq!(song.physical_channels, 2);
    assert_eq!(
        read_track_samples(&image, 0, 2),
        [be_i24(15 << 8), be_i24(71 << 7)].concat()
    );
    assert_eq!(
        read_track_samples(&image, 1, 2),
        [be_i24(111 << 7), be_i24(75 << 8)].concat()
    );
}

#[test]
fn round_trips_track_list_samples_through_copy_to_pc() {
    let dir = TempDir::new("roundtrip");
    let first = dir.path().join("first.wav");
    let second = dir.path().join("second.wav");
    let image = dir.path().join("weekend.h24");
    let output_dir = dir.path().join("export");
    std::fs::create_dir(&output_dir).unwrap();
    let mut pcm = Vec::new();
    for frame in [(10i16, 20i16), (30, 41)] {
        pcm.extend(frame.0.to_le_bytes());
        pcm.extend(frame.1.to_le_bytes());
    }
    write_pcm_wav(&first, 2, 48_000, 16, &pcm);
    pcm.clear();
    for frame in [(50i16, 61i16), (70, 80)] {
        pcm.extend(frame.0.to_le_bytes());
        pcm.extend(frame.1.to_le_bytes());
    }
    write_pcm_wav(&second, 2, 48_000, 16, &pcm);
    let options = batch_options(&image, vec![first, second], 2);
    import_track_list(&options).unwrap();
    let copy_options = crate::CopyOptions {
        song: Some(1),
        tracks: vec![true, true, false, false, false, false, false, false],
        output_dir: output_dir.clone(),
        format: crate::CopyFormat::Wav24,
        start_wample: Some(0),
        end_wample: Some(2),
        sample_rate: Some(48_000),
        autosplit: false,
        max_split_bytes: 0,
        filename_format: "<t#>".to_owned(),
        ..crate::CopyOptions::default()
    };

    let plan = crate::plan_copy(&image, &copy_options).unwrap();
    crate::copy_to_pc(&image, &copy_options, false).unwrap();

    assert_eq!(plan.len(), 2);
    for (index, expected) in [vec![15 << 8, 71 << 7], vec![111 << 7, 75 << 8]]
        .into_iter()
        .enumerate()
    {
        let wav = crate::read_pcm_wav_file(&plan[index].path).unwrap();
        assert_eq!(wav.channels, 1);
        assert_eq!(wav.sample_rate, 48_000);
        assert_eq!(wav.bits_per_sample, 24);
        assert_eq!(wav.samples, expected);
    }
}

#[test]
fn batch_import_reports_progress_and_completes() {
    let dir = TempDir::new("import_progress");
    let wav = dir.path().join("track.wav");
    let image = dir.path().join("progress.h24");
    let mut pcm = Vec::new();
    for frame in [(10i16, 20i16), (30, 40)] {
        pcm.extend(frame.0.to_le_bytes());
        pcm.extend(frame.1.to_le_bytes());
    }
    write_pcm_wav(&wav, 2, 48_000, 16, &pcm);
    let options = batch_options(&image, vec![wav], 1);
    let events = RefCell::new(Vec::new());

    let report = import_track_list_with_progress(
        &options,
        Some(&|progress| events.borrow_mut().push(*progress)),
        None,
    )
    .unwrap();

    assert_eq!(report.imported_tracks, 1);
    assert!(!events.borrow().is_empty());
    assert_eq!(
        events.borrow().last().map(TransferProgress::percent),
        Some(100)
    );
}

#[test]
fn pre_cancelled_batch_import_returns_cancelled() {
    let dir = TempDir::new("import_cancel");
    let wav = dir.path().join("track.wav");
    let image = dir.path().join("cancelled.h24");
    let mut pcm = Vec::new();
    for frame in [(10i16, 20i16), (30, 40)] {
        pcm.extend(frame.0.to_le_bytes());
        pcm.extend(frame.1.to_le_bytes());
    }
    write_pcm_wav(&wav, 2, 48_000, 16, &pcm);
    let options = batch_options(&image, vec![wav], 1);
    let controller = TransferController::new();
    controller.cancel();

    let result = import_track_list_with_progress(&options, None, Some(&controller));

    assert!(matches!(result, Err(ImportError::Cancelled)));
    assert!(!image.exists());
}

#[test]
fn batch_import_collects_each_warning_once() {
    let dir = TempDir::new("warnings");
    let source = dir.path().join("track.wav");
    let image = dir.path().join("warnings.h24");
    let mut pcm = Vec::new();
    pcm.extend(10i16.to_le_bytes());
    pcm.extend(20i16.to_le_bytes());
    write_pcm_wav(&source, 2, 48_000, 16, &pcm);
    let options = batch_options(&image, vec![source], 1);
    let seen = RefCell::new(Vec::new());

    let report = import_track_list_with_warnings(
        &options,
        Some(&|warning: &ImportWarning| {
            seen.borrow_mut().push(warning.clone());
            true
        }),
    )
    .unwrap();

    assert_eq!(seen.borrow().len(), 2);
    assert_eq!(report.warnings.len(), 2);
    assert_eq!(report.warnings[0].title, "Source bit depth differs");
    assert_eq!(report.warnings[1].title, "Source has multiple channels");
    assert_eq!(report.imported_tracks, 1);
}

#[test]
fn batch_import_accepts_a_rate_mismatch_without_resampling() {
    let dir = TempDir::new("batch_rate");
    let source = dir.path().join("track.wav");
    let image = dir.path().join("batch_rate.h24");
    let mut pcm = Vec::new();
    pcm.extend(le_i24(7));
    pcm.extend(le_i24(9));
    write_pcm_wav(&source, 1, 44_100, 24, &pcm);
    let options = batch_options(&image, vec![source], 1);

    let report = import_track_list(&options).unwrap();

    assert_eq!(report.warnings.len(), 1);
    assert_eq!(report.warnings[0].title, "Source sample rate differs");
    let (song, _) = first_song(&image);
    assert_eq!(song.sample_rate, 48_000);
    assert_eq!(read_track_samples(&image, 0, 2), [0, 0, 7, 0, 0, 9]);
}

#[test]
fn batch_import_warning_cancel_leaves_no_image() {
    let dir = TempDir::new("batch_cancel_warning");
    let source = dir.path().join("track.wav");
    let image = dir.path().join("batch_cancel_warning.h24");
    let mut pcm = Vec::new();
    pcm.extend(10i16.to_le_bytes());
    write_pcm_wav(&source, 1, 48_000, 16, &pcm);
    let options = batch_options(&image, vec![source], 1);

    let result = import_track_list_with_warnings(&options, Some(&|_| false));

    assert!(matches!(result, Err(ImportError::Cancelled)));
    assert!(!image.exists());
}
