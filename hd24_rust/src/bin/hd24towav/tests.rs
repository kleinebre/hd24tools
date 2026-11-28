use super::*;
use hd24_rust::format::{
    FIRST_PROJECT_SECTOR, FIRST_SONG_SECTOR, FormatParams, MIN_TOTAL_SECTORS, SONG_ALLOC_SECTORS,
    SONG_ENTRY_SECTORS, create_smart_hd24_image,
};
use hd24_rust::{SECTOR_SIZE, SectorSource, swap_words_in_place};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(tag: &str, extension: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24towav_{}_{}_{}.{}",
            std::process::id(),
            tag,
            id,
            extension
        ));
        Self(path)
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }

    fn as_str(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn args(items: &[&str]) -> impl Iterator<Item = String> {
    items.iter().map(|item| (*item).to_owned())
}

fn write_be_sample(buffer: &mut [u8], offset: usize, value: u32) {
    let bytes = value.to_be_bytes();
    buffer[offset..offset + 3].copy_from_slice(&bytes[1..4]);
}

#[test]
fn parses_raw_arguments() {
    let options = parse_args(args(&[
        "--rate=48000",
        "--bits=24",
        "input.raw",
        "output.wav",
    ]))
    .unwrap();

    assert_eq!(options.input.as_deref(), Some("input.raw"));
    assert_eq!(options.output.as_deref(), Some("output.wav"));
    assert_eq!(options.rate, Some(48_000));
    assert_eq!(options.bits, Some(24));
    assert!(!options.help);
}

#[test]
fn parses_image_arguments() {
    let options = parse_args(args(&[
        "--image=drive.h24",
        "--song=2",
        "--track=3",
        "--output=out.wav",
        "--bits=16",
    ]))
    .unwrap();

    assert_eq!(options.image.as_deref(), Some("drive.h24"));
    assert_eq!(options.song, Some(2));
    assert_eq!(options.track, Some(3));
    assert_eq!(options.output.as_deref(), Some("out.wav"));
    assert_eq!(options.bits, Some(16));
}

#[test]
fn accepts_list_mode() {
    let options = parse_args(args(&["--image=drive.h24", "--list"])).unwrap();
    assert!(options.list);
}

#[test]
fn rejects_invalid_arguments() {
    assert!(parse_args(args(&["--bits=8", "in.raw"])).is_err());
    assert!(parse_args(args(&["--rate=0", "in.raw"])).is_err());
    assert!(parse_args(args(&["--image=drive.h24", "--list", "--song=1"])).is_err());
    assert!(parse_args(args(&["--image=drive.h24", "--list", "--track=1"])).is_err());
    assert!(parse_args(args(&["--image=drive.h24", "in.raw"])).is_err());
    assert!(parse_args(args(&["--image=drive.h24", "--song=1"])).is_err());
    assert!(parse_args(args(&["--image=drive.h24", "--output=out.wav"])).is_err());
    assert!(parse_args(args(&["--song=1", "in.raw"])).is_err());
    assert!(parse_args(args(&["--track=1", "in.raw"])).is_err());
    assert!(parse_args(args(&["--list"])).is_err());
    assert!(parse_args(args(&["--song=0", "--image=drive.h24"])).is_err());
    assert!(parse_args(args(&["--track=0", "--image=drive.h24"])).is_err());
    assert!(parse_args(args(&["a", "b", "c"])).is_err());
    assert!(parse_args(args(&["--bogus"])).is_err());
}

#[test]
fn derives_raw_output_names() {
    assert_eq!(
        default_raw_output(Path::new("take.raw")),
        PathBuf::from("take.wav")
    );
    assert_eq!(
        default_raw_output(Path::new("take")),
        PathBuf::from("take.wav")
    );
    assert_eq!(
        default_raw_output(Path::new("take.wav")),
        PathBuf::from("take.wav.wav")
    );
}

#[test]
fn converts_raw_24_bit_samples_to_wav() {
    let input = TempPath::new("raw_in", "raw");
    let output = TempPath::new("raw_out", "wav");
    let mut samples = [0u8; 9];
    write_be_sample(&mut samples, 0, 0x01_0203);
    write_be_sample(&mut samples, 3, 0x04_0506);
    write_be_sample(&mut samples, 6, 0x07_0809);
    std::fs::write(input.path(), samples).unwrap();

    let frames = convert_raw(input.path(), output.path(), 48_000, 24).unwrap();
    let wav = std::fs::read(output.path()).unwrap();

    assert_eq!(frames, 3);
    assert_eq!(wav.len(), 44 + 9);
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[36..40], b"data");
    assert_eq!(
        &wav[44..],
        &[0x03, 0x02, 0x01, 0x06, 0x05, 0x04, 0x09, 0x08, 0x07]
    );
}

#[test]
fn converts_raw_to_16_bit_wav() {
    let input = TempPath::new("raw16_in", "raw");
    let output = TempPath::new("raw16_out", "wav");
    let mut samples = [0u8; 3];
    write_be_sample(&mut samples, 0, 0x01_0203);
    std::fs::write(input.path(), samples).unwrap();

    convert_raw(input.path(), output.path(), 44_100, 16).unwrap();
    let wav = std::fs::read(output.path()).unwrap();
    assert_eq!(&wav[44..], &[0x02, 0x01]);
}

#[test]
fn rejects_unaligned_raw_input() {
    let input = TempPath::new("raw_bad_in", "raw");
    let output = TempPath::new("raw_bad_out", "wav");
    std::fs::write(input.path(), [0u8; 4]).unwrap();

    assert!(convert_raw(input.path(), output.path(), 48_000, 24).is_err());
}

#[test]
fn lists_songs_from_fixture() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../images/longliverec.h24");
    let source = open_sector_source(&path, OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    let drive = DriveInfo::read(&mut fst).unwrap();
    let songs = collect_songs(&mut fst, &superblock, &drive).unwrap();

    assert_eq!(songs.len(), 18);
    assert_eq!(songs[0].project_name, "44.1 kHz");
    assert_eq!(songs[0].song.name(), "2 Tracks");
    assert_eq!(songs[10].project_name, "88.2 kHz");
    assert_eq!(songs[10].song.physical_channels, 4);
    assert_eq!(songs[10].song.logical_channels(), 2);
    assert_eq!(songs[13].song.physical_channels, 24);
    assert_eq!(songs[13].song.logical_channels(), 12);

    let listing = format_song_list(&songs);
    assert!(listing.contains("44.1 kHz / 2 Tracks"));
    assert!(listing.contains("88.2 kHz / 2 Tracks  88200 Hz, 2 ch"));
    assert!(listing.contains("88.2 kHz / 12Tracks  88200 Hz, 12 ch"));
}

#[test]
fn extracts_a_track_from_a_synthetic_image() {
    let image = TempPath::new("image", "h24");
    let output = TempPath::new("track", "wav");
    create_synthetic_image(image.path());

    let options = Options {
        image: Some(image.as_str().to_owned()),
        song: Some(1),
        track: Some(1),
        output: Some(output.as_str().to_owned()),
        bits: Some(24),
        ..Options::default()
    };
    let message = run_image(&options, image.as_str()).unwrap();
    assert!(message.contains("Exported song 1"));

    let wav = std::fs::read(output.path()).unwrap();
    assert_eq!(wav.len(), 44 + 9);
    assert_eq!(
        &wav[44..],
        &[0x03, 0x02, 0x01, 0x06, 0x05, 0x04, 0x09, 0x08, 0x07]
    );
}

fn create_synthetic_image(path: &Path) {
    let params = FormatParams {
        total_sectors: MIN_TOTAL_SECTORS,
        volume_name: "Test Volume".to_owned(),
        project_name: "Old Project".to_owned(),
    };
    create_smart_hd24_image(path, &params, true).unwrap();

    let mut project = [0u8; SECTOR_SIZE];
    project[0x0c..0x10].copy_from_slice(&1u32.to_be_bytes());
    project[0x10..0x14].copy_from_slice(&FIRST_SONG_SECTOR.to_be_bytes());
    project[0x20..0x24].copy_from_slice(&FIRST_SONG_SECTOR.to_be_bytes());
    project[0x1b8..0x1bc].copy_from_slice(b"Test");
    swap_words_in_place(&mut project);

    let mut song = vec![0u8; SONG_ENTRY_SECTORS as usize * SECTOR_SIZE];
    song[0x00..0x04].copy_from_slice(&1u32.to_be_bytes());
    song[0x31] = 1;
    song[0x34..0x38].copy_from_slice(&(48_000u32 << 8).to_be_bytes());
    song[0x37] = 24;
    song[0x38..0x3c].copy_from_slice(&3u32.to_be_bytes());
    song[0x3b8..0x3bc].copy_from_slice(b"Test");
    swap_words_in_place(&mut song);

    let mut allocation = vec![0u8; SONG_ALLOC_SECTORS as usize * SECTOR_SIZE];
    allocation[0..4].copy_from_slice(&0x100u32.to_be_bytes());
    allocation[4..8].copy_from_slice(&1u32.to_be_bytes());
    swap_words_in_place(&mut allocation);

    let mut audio = vec![0u8; 3 * SECTOR_SIZE];
    write_be_sample(&mut audio, 0, 0x01_0203);
    write_be_sample(&mut audio, 3, 0x04_0506);
    write_be_sample(&mut audio, 6, 0x07_0809);

    let mut source = open_sector_source(path, OpenMode::ReadWrite).unwrap();
    source
        .write_sectors(u64::from(FIRST_PROJECT_SECTOR), &project)
        .unwrap();
    source
        .write_sectors(u64::from(FIRST_SONG_SECTOR), &song)
        .unwrap();
    source
        .write_sectors(
            u64::from(FIRST_SONG_SECTOR + SONG_ENTRY_SECTORS),
            &allocation,
        )
        .unwrap();
    source.write_sectors(0x100, &audio).unwrap();
}
