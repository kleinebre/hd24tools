use super::*;
use hd24_rust::fst::SONG_INFO_BYTES;
use std::path::Path;

fn args(items: &[&str]) -> impl Iterator<Item = String> {
    items.iter().map(|item| (*item).to_owned())
}

#[test]
fn parses_device_argument() {
    assert_eq!(
        parse_args(args(&["--dev=image.h24"]))
            .unwrap()
            .device
            .as_deref(),
        Some("image.h24")
    );
    assert_eq!(
        parse_args(args(&["--dev", "image.h24"]))
            .unwrap()
            .device
            .as_deref(),
        Some("image.h24")
    );
    assert_eq!(
        parse_args(args(&["image.h24"])).unwrap().device.as_deref(),
        Some("image.h24")
    );
    assert!(parse_args(args(&["--help"])).unwrap().help);
    assert!(parse_args(args(&[])).unwrap().device.is_none());
}

#[test]
fn rejects_bad_arguments() {
    assert!(parse_args(args(&["--unknown"])).is_err());
    assert!(parse_args(args(&["a.h24", "b.h24"])).is_err());
    assert!(parse_args(args(&["--dev"])).is_err());
}

#[test]
fn formats_song_line_and_duration() {
    let mut song = SongEntry::parse(&[0u8; SONG_INFO_BYTES]);
    song.sample_rate = 44_100;
    song.physical_channels = 24;
    song.wamples = 44_100 * 75;
    song.long_name[..8].copy_from_slice(b"Song One");
    let line = format_song(3, &song);
    assert!(line.starts_with("   3: Song One            "));
    assert!(line.contains("00:01:15.00, 24ch. 44100 Hz"));
}

#[test]
fn detected_devices_requires_a_drive() {
    let error = detected_devices(Vec::new()).err().unwrap();
    assert!(error.contains("No HD24 drive found"));
}

#[test]
fn detected_devices_converts_paths() {
    let devices =
        detected_devices(vec![PathBuf::from("/dev/sdb"), PathBuf::from("/dev/sdc")]).unwrap();
    assert_eq!(devices, vec!["/dev/sdb", "/dev/sdc"]);
}

#[test]
fn reports_info_for_fixture_image() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../images/longliverec.h24");
    let mut report = String::new();
    build_device_report(path.to_str().unwrap(), &mut report).unwrap();
    assert!(report.contains("Volume name            : LongLiveRec"));
    assert!(report.contains("Number of projects     : 4"));
    assert!(report.contains("Project 1: 44.1 kHz"));
}
