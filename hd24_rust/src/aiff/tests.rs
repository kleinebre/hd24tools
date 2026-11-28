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
