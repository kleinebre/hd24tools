use super::*;
use std::io::Cursor;

#[test]
fn writes_pcm_through_selected_container() {
    let spec = AudioSpec::pcm(AudioContainer::Aiff, 1, 48_000, 24);
    let mut writer = AudioWriter::new(spec, Cursor::new(Vec::new())).unwrap();
    writer.write_pcm(&[0x12, 0x34, 0x56]).unwrap();
    let bytes = writer.finish().unwrap().into_inner();
    assert_eq!(&bytes[0..4], b"FORM");

    let spec = AudioSpec::pcm(AudioContainer::Wav, 1, 48_000, 16);
    let mut writer = AudioWriter::new(spec, Cursor::new(Vec::new())).unwrap();
    writer.write_pcm(&[0, 0]).unwrap();
    let bytes = writer.finish().unwrap().into_inner();
    assert_eq!(&bytes[0..4], b"RIFF");
}

#[test]
fn rejects_float_audio_for_aiff() {
    let spec = AudioSpec::float(AudioContainer::Aiff, 2, 48_000);
    assert!(AudioWriter::new(spec, Cursor::new(Vec::new())).is_err());
}
