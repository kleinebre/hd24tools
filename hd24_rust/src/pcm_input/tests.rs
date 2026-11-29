use super::*;
use crate::aiff::AiffWriter;
use crate::wav::WavWriter;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct SourceFile(PathBuf);

impl SourceFile {
    fn new(tag: &str, bytes: &[u8]) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24_rust_input_{tag}_{}_{}.wav",
            std::process::id(),
            id
        ));
        std::fs::write(&path, bytes).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SourceFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn reads_wav_and_aiff_by_container_content() {
    let mut wav = WavWriter::new(Cursor::new(Vec::new()), 1, 48_000, 24).unwrap();
    wav.write_pcm(&[0x56, 0x34, 0x12]).unwrap();
    let wav_bytes = wav.finish().unwrap().into_inner();
    let mut aiff = AiffWriter::new(Cursor::new(Vec::new()), 1, 44_100).unwrap();
    aiff.write_be24(&[0x12, 0x34, 0x56]).unwrap();
    let aiff_bytes = aiff.finish().unwrap().into_inner();

    let wav_input = read_pcm_input(&wav_bytes).unwrap();
    let aiff_input = read_pcm_input(&aiff_bytes).unwrap();

    assert_eq!(wav_input.samples, [0x12_3456]);
    assert_eq!(wav_input.sample_rate, 48_000);
    assert_eq!(aiff_input.samples, [0x12_3456]);
    assert_eq!(aiff_input.sample_rate, 44_100);
}

#[test]
fn reads_a_file_with_a_misleading_extension() {
    let mut aiff = AiffWriter::new(Cursor::new(Vec::new()), 1, 48_000).unwrap();
    aiff.write_be24(&[0x00, 0x00, 0x01]).unwrap();
    let file = SourceFile::new("aiff", &aiff.finish().unwrap().into_inner());

    let input = read_pcm_input_file(file.path()).unwrap();

    assert_eq!(input.samples, [1]);
    assert_eq!(input.sample_rate, 48_000);
}

#[test]
fn rejects_unknown_audio_containers() {
    assert!(matches!(
        read_pcm_input(b"not an audio container at all"),
        Err(InputError::UnknownContainer)
    ));
}

#[test]
fn input_samples_convert_to_signed_24_bit() {
    assert_eq!(input_sample_to_i24(InputSample::I16(0)), 0);
    assert_eq!(input_sample_to_i24(InputSample::I16(i16::MAX)), 8_388_352);
    assert_eq!(input_sample_to_i24(InputSample::I24(0x12_3456)), 0x12_3456);
    assert_eq!(input_sample_to_i24(InputSample::I32(i32::MAX)), 8_388_607);
    assert_eq!(input_sample_to_i24(InputSample::F32(0.25)), 2_097_152);
    assert_eq!(input_sample_to_i24(InputSample::F32(-0.5)), -4_194_304);
}

#[test]
fn float_input_clamps_out_of_range_and_treats_nan_as_silence() {
    assert_eq!(input_sample_to_i24(InputSample::F32(2.0)), 8_388_607);
    assert_eq!(input_sample_to_i24(InputSample::F32(-2.0)), -8_388_607);
    assert_eq!(input_sample_to_i24(InputSample::F32(f32::NAN)), 0);
}
