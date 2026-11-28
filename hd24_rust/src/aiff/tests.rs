use super::*;
use std::io::Cursor;

#[test]
fn writes_and_patches_aiff_header() {
    let mut writer = AiffWriter::new(Cursor::new(Vec::new()), 1, 48_000).unwrap();
    writer
        .write_be24(&[0x12, 0x34, 0x56, 0xff, 0xff, 0xff])
        .unwrap();
    let bytes = writer.finish().unwrap().into_inner();

    assert_eq!(bytes.len(), 54 + 6);
    assert_eq!(&bytes[0..4], b"FORM");
    assert_eq!(&bytes[8..12], b"AIFF");
    assert_eq!(&bytes[12..16], b"COMM");
    assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 18);
    assert_eq!(u16::from_be_bytes([bytes[20], bytes[21]]), 1);
    assert_eq!(u32::from_be_bytes(bytes[22..26].try_into().unwrap()), 2);
    assert_eq!(u16::from_be_bytes([bytes[26], bytes[27]]), 24);
    assert_eq!(&bytes[28..38], &[0x40, 0x0e, 0xbb, 0x80, 0, 0, 0, 0, 0, 0]);
    assert_eq!(&bytes[38..42], b"SSND");
    assert_eq!(u32::from_be_bytes(bytes[42..46].try_into().unwrap()), 14);
    assert_eq!(u32::from_be_bytes(bytes[4..8].try_into().unwrap()), 52);
    assert_eq!(&bytes[54..60], &[0x12, 0x34, 0x56, 0xff, 0xff, 0xff]);
}

#[test]
fn rejects_unaligned_aiff_data() {
    let mut writer = AiffWriter::new(Cursor::new(Vec::new()), 2, 48_000).unwrap();
    assert!(writer.write_be24(&[0, 0, 0]).is_err());
}

fn be16(value: u16) -> Vec<u8> {
    value.to_be_bytes().to_vec()
}

fn be32(value: u32) -> Vec<u8> {
    value.to_be_bytes().to_vec()
}

fn be24(value: i32) -> Vec<u8> {
    let value = value as u32 & 0x00ff_ffff;
    vec![(value >> 16) as u8, (value >> 8) as u8, value as u8]
}

fn aiff_bytes(
    kind: &[u8; 4],
    channels: u16,
    bits: u16,
    rate: u32,
    compression: Option<&[u8; 4]>,
    pcm: &[u8],
) -> Vec<u8> {
    let width = usize::from(bits / 8);
    let frames = u32::try_from(pcm.len() / (width * usize::from(channels))).unwrap();
    let mut comm = Vec::new();
    comm.extend(be16(channels));
    comm.extend(be32(frames));
    comm.extend(be16(bits));
    comm.extend(extended80(rate));
    if let Some(compression) = compression {
        comm.extend(compression);
        comm.push(0);
    }
    if comm.len() % 2 == 1 {
        comm.push(0);
    }
    let mut ssnd = vec![0u8; 8];
    ssnd.extend(pcm);
    if ssnd.len() % 2 == 1 {
        ssnd.push(0);
    }
    let mut bytes = Vec::new();
    bytes.extend(b"FORM");
    bytes.extend(be32((4 + 8 + comm.len() + 8 + ssnd.len()) as u32));
    bytes.extend(kind);
    bytes.extend(b"COMM");
    bytes.extend(be32(comm.len() as u32));
    bytes.extend(&comm);
    bytes.extend(b"SSND");
    bytes.extend(be32(ssnd.len() as u32));
    bytes.extend(&ssnd);
    bytes
}

#[test]
fn reads_24_bit_aiff_samples_and_rate() {
    let mut pcm = Vec::new();
    pcm.extend(be24(1));
    pcm.extend(be24(-1));
    let bytes = aiff_bytes(b"AIFF", 1, 24, 44_100, None, &pcm);

    let parsed = read_pcm_aiff(&bytes).unwrap();

    assert_eq!(parsed.channels, 1);
    assert_eq!(parsed.sample_rate, 44_100);
    assert_eq!(parsed.bits_per_sample, 24);
    assert_eq!(parsed.format, crate::pcm_input::SampleFormat::Pcm);
    assert_eq!(parsed.samples, [1, -1]);
    assert_eq!(parsed.frames(), 2);
}

#[test]
fn scales_16_and_32_bit_aiff_samples_to_24_bit() {
    let sixteen = [0x7fffu16.to_be_bytes(), 0x8000u16.to_be_bytes()].concat();
    let parsed16 = read_pcm_aiff(&aiff_bytes(b"AIFF", 1, 16, 48_000, None, &sixteen)).unwrap();
    assert_eq!(parsed16.samples, [8_388_352, -8_388_608]);

    let thirty_two = [i32::MAX.to_be_bytes(), i32::MIN.to_be_bytes()].concat();
    let parsed32 = read_pcm_aiff(&aiff_bytes(b"AIFF", 1, 32, 96_000, None, &thirty_two)).unwrap();
    assert_eq!(parsed32.samples, [8_388_607, -8_388_608]);
}

#[test]
fn reads_uncompressed_aifc_in_both_byte_orders() {
    let be = read_pcm_aiff(&aiff_bytes(
        b"AIFC",
        1,
        16,
        48_000,
        Some(b"NONE"),
        &1234i16.to_be_bytes(),
    ))
    .unwrap();
    let le = read_pcm_aiff(&aiff_bytes(
        b"AIFC",
        1,
        16,
        48_000,
        Some(b"sowt"),
        &1234i16.to_le_bytes(),
    ))
    .unwrap();

    assert_eq!(be.samples, [1234 << 8]);
    assert_eq!(le.samples, [1234 << 8]);
}

#[test]
fn rejects_compressed_aifc_and_truncated_aiff() {
    let compressed = aiff_bytes(
        b"AIFC",
        1,
        16,
        48_000,
        Some(b"alaw"),
        &1234i16.to_be_bytes(),
    );
    assert!(matches!(
        read_pcm_aiff(&compressed),
        Err(AiffError::UnsupportedCompression([b'a', b'l', b'a', b'w']))
    ));

    let mut bytes = aiff_bytes(b"AIFF", 1, 24, 48_000, None, &be24(1));
    bytes.pop();
    assert!(read_pcm_aiff(&bytes).is_err());
}
