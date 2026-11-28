use super::*;
use std::io::Cursor;

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[test]
fn writes_a_24_bit_stereo_header() {
    let cursor = Cursor::new(Vec::new());
    let mut wav = WavWriter::new(cursor, 2, 48_000, 24).unwrap();
    wav.write_pcm(&[0u8; 12]).unwrap();
    let output = wav.finish().unwrap().into_inner();

    assert_eq!(&output[0..4], b"RIFF");
    assert_eq!(read_u32(&output, 4), 48);
    assert_eq!(&output[8..12], b"WAVE");
    assert_eq!(&output[12..16], b"fmt ");
    assert_eq!(read_u32(&output, 16), 16);
    assert_eq!(read_u16(&output, 20), 1);
    assert_eq!(read_u16(&output, 22), 2);
    assert_eq!(read_u32(&output, 24), 48_000);
    assert_eq!(read_u32(&output, 28), 288_000);
    assert_eq!(read_u16(&output, 32), 6);
    assert_eq!(read_u16(&output, 34), 24);
    assert_eq!(&output[36..40], b"data");
    assert_eq!(read_u32(&output, 40), 12);
    assert_eq!(output.len(), WAV_HEADER_BYTES as usize + 12);
}

#[test]
fn writes_an_empty_header() {
    let cursor = Cursor::new(Vec::new());
    let wav = WavWriter::new(cursor, 1, 44_100, 16).unwrap();
    let output = wav.finish().unwrap().into_inner();
    assert_eq!(output.len(), WAV_HEADER_BYTES as usize);
    assert_eq!(read_u32(&output, 4), 36);
    assert_eq!(read_u32(&output, 40), 0);
    assert_eq!(read_u16(&output, 32), 2);
    assert_eq!(read_u16(&output, 34), 16);
}

#[test]
fn writes_a_float_stereo_header_and_samples() {
    let cursor = Cursor::new(Vec::new());
    let mut wav = WavWriter::new_float(cursor, 2, 96_000).unwrap();
    wav.write_f32_frames(&[0.0, 0.5, -0.5, 1.0]).unwrap();
    let output = wav.finish().unwrap().into_inner();

    assert_eq!(&output[0..4], b"RIFF");
    assert_eq!(read_u32(&output, 4), WAV_HEADER_BYTES as u32 + 16 - 8);
    assert_eq!(read_u16(&output, 20), 3);
    assert_eq!(read_u16(&output, 22), 2);
    assert_eq!(read_u32(&output, 24), 96_000);
    assert_eq!(read_u32(&output, 28), 96_000 * 8);
    assert_eq!(read_u16(&output, 32), 8);
    assert_eq!(read_u16(&output, 34), 32);
    assert_eq!(read_u32(&output, 40), 16);
    assert_eq!(&output[44..48], &0.0f32.to_le_bytes());
    assert_eq!(&output[48..52], &0.5f32.to_le_bytes());
    assert_eq!(&output[52..56], &(-0.5f32).to_le_bytes());
    assert_eq!(&output[56..60], &1.0f32.to_le_bytes());
    assert_eq!(output.len(), WAV_HEADER_BYTES as usize + 16);
}

#[test]
fn rejects_float_frames_on_a_pcm_writer() {
    let cursor = Cursor::new(Vec::new());
    let mut wav = WavWriter::new(cursor, 1, 48_000, 16).unwrap();
    assert!(wav.write_f32_frames(&[0.0, 0.5]).is_err());
}

#[test]
fn rejects_bad_parameters_and_misaligned_data() {
    assert!(WavWriter::new(Cursor::new(Vec::new()), 0, 48_000, 24).is_err());
    assert!(WavWriter::new(Cursor::new(Vec::new()), 1, 0, 24).is_err());
    assert!(WavWriter::new(Cursor::new(Vec::new()), 1, 48_000, 8).is_err());

    let cursor = Cursor::new(Vec::new());
    let mut wav = WavWriter::new(cursor, 2, 48_000, 24).unwrap();
    assert!(wav.write_pcm(&[0u8; 3]).is_err());
}

fn le_i16(value: i16) -> Vec<u8> {
    value.to_le_bytes().to_vec()
}

fn le_i24(value: i32) -> Vec<u8> {
    let value = value as u32 & 0x00ff_ffff;
    vec![value as u8, (value >> 8) as u8, (value >> 16) as u8]
}

fn le_i32(value: i32) -> Vec<u8> {
    value.to_le_bytes().to_vec()
}

fn pcm_wav(channels: u16, bits: u16, rate: u32, pcm: &[u8]) -> Vec<u8> {
    let mut wav = WavWriter::new(Cursor::new(Vec::new()), channels, rate, bits).unwrap();
    wav.write_pcm(pcm).unwrap();
    wav.finish().unwrap().into_inner()
}

#[test]
fn reads_mono_24_bit_pcm_and_sign_extends_samples() {
    let mut pcm = Vec::new();
    pcm.extend(le_i24(0));
    pcm.extend(le_i24(-1));
    pcm.extend(le_i24(1));
    pcm.extend(le_i24(-8_388_608));
    let wav = pcm_wav(1, 24, 48_000, &pcm);

    let parsed = read_pcm_wav(&wav).unwrap();

    assert_eq!(parsed.channels, 1);
    assert_eq!(parsed.bits_per_sample, 24);
    assert_eq!(parsed.sample_rate, 48_000);
    assert_eq!(parsed.samples, [0, -1, 1, -8_388_608]);
    assert_eq!(parsed.frames(), 4);
}

#[test]
fn scales_16_and_32_bit_samples_to_24_bit() {
    let mut pcm16 = Vec::new();
    pcm16.extend(le_i16(i16::MIN));
    pcm16.extend(le_i16(i16::MAX));
    pcm16.extend(le_i16(-1));
    let parsed16 = read_pcm_wav(&pcm_wav(1, 16, 44_100, &pcm16)).unwrap();
    assert_eq!(parsed16.samples, [-8_388_608, 8_388_352, -256]);

    let mut pcm32 = Vec::new();
    pcm32.extend(le_i32(i32::MAX));
    pcm32.extend(le_i32(i32::MIN));
    pcm32.extend(le_i32(0x1234));
    let parsed32 = read_pcm_wav(&pcm_wav(1, 32, 96_000, &pcm32)).unwrap();
    assert_eq!(parsed32.samples, [8_388_607, -8_388_608, 0x12]);
}

#[test]
fn reads_multichannel_frames_in_channel_order() {
    let mut pcm = Vec::new();
    pcm.extend(le_i24(10));
    pcm.extend(le_i24(20));
    pcm.extend(le_i24(30));
    pcm.extend(le_i24(40));

    let parsed = read_pcm_wav(&pcm_wav(2, 24, 48_000, &pcm)).unwrap();

    assert_eq!(parsed.channels, 2);
    assert_eq!(parsed.frames(), 2);
    assert_eq!(parsed.samples, [10, 20, 30, 40]);
}

#[test]
fn reads_float_wav_samples_as_clamped_24_bit() {
    let mut wav = WavWriter::new_float(Cursor::new(Vec::new()), 1, 48_000).unwrap();
    wav.write_f32_frames(&[-1.0, 0.5, 2.0]).unwrap();
    let bytes = wav.finish().unwrap().into_inner();

    let parsed = read_pcm_wav(&bytes).unwrap();

    assert_eq!(parsed.format, SampleFormat::Float);
    assert_eq!(parsed.bits_per_sample, 32);
    assert_eq!(parsed.samples, [-8_388_607, 4_194_303, 8_388_607]);
}

#[test]
fn rejects_truncated_data_chunk() {
    let mut pcm = Vec::new();
    pcm.extend(le_i24(1));
    pcm.extend(le_i24(2));
    let mut bytes = pcm_wav(1, 24, 48_000, &pcm);
    bytes.pop();

    assert!(read_pcm_wav(&bytes).is_err());
}
