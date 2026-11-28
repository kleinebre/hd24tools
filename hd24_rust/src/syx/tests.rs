use super::*;

fn binary_with_length(length: usize) -> Vec<u8> {
    let mut data: Vec<u8> = (0..length).map(|index| (index % 256) as u8).collect();
    if data.len() >= 8 {
        data[..8].copy_from_slice(b"HD24CODE");
    }
    if data.len() >= LENGTH_END {
        let declared = u32::try_from(data.len()).unwrap();
        data[LENGTH_OFFSET..LENGTH_END].copy_from_slice(&declared.to_be_bytes());
    }
    data
}

fn sum_bytes(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |sum, &byte| sum.wrapping_add(byte))
}

#[test]
fn round_trips_binary_with_declared_length() {
    let payload = binary_with_length(100);
    let syx = encode_syx(&payload);

    let decoded = decode_syx(&syx).unwrap();

    assert_eq!(decoded.data, payload);
    assert_eq!(decoded.declared_length, Some(100));
    assert_eq!(decoded.checksum, sum_bytes(&payload));
}

#[test]
fn stops_at_declared_length() {
    let mut payload = binary_with_length(80);
    let declared = 50u32;
    payload[LENGTH_OFFSET..LENGTH_END].copy_from_slice(&declared.to_be_bytes());
    let syx = encode_syx(&payload);

    let decoded = decode_syx(&syx).unwrap();

    assert_eq!(decoded.data.len(), declared as usize);
    assert_eq!(decoded.data, payload[..declared as usize]);
}

#[test]
fn decodes_until_end_marker_when_length_is_zero() {
    let mut payload = binary_with_length(90);
    payload[LENGTH_OFFSET..LENGTH_END].fill(0);
    let syx = encode_syx(&payload);

    let decoded = decode_syx(&syx).unwrap();

    assert_eq!(decoded.data, payload);
    assert_eq!(decoded.declared_length, None);
    assert!(decoded.terminated);
}

#[test]
fn maps_most_significant_bit_first() {
    let mut payload = vec![0u8; GROUP_SIZE - 1];
    payload[0] = 0x80;
    payload[GROUP_SIZE - 2] = 0x80;

    let syx = encode_syx(&payload);
    let decoded = decode_syx(&syx).unwrap();

    assert_eq!(decoded.data, payload);
    assert_eq!(syx[SYX_HEADER_LEN], 0x41);
}

#[test]
fn stops_at_end_marker_inside_group() {
    let input = [
        SYSEX_START,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0x40,
        0x01,
        0x02,
        SYSEX_END,
        0x03,
        0x04,
    ];

    let decoded = decode_syx(&input).unwrap();

    assert_eq!(decoded.data, vec![0x81, 0x02]);
    assert_eq!(decoded.checksum, 0x83);
    assert!(decoded.terminated);
}

#[test]
fn truncated_input_decodes_partial_data() {
    let payload = binary_with_length(100);
    let syx = encode_syx(&payload);
    let truncated = &syx[..SYX_HEADER_LEN + 10];

    let decoded = decode_syx(truncated).unwrap();

    assert!(!decoded.data.is_empty());
    assert!(decoded.data.len() < payload.len());
    assert_eq!(decoded.data, payload[..decoded.data.len()]);
    assert!(!decoded.terminated);
}

#[test]
fn preserves_header_checksum_bytes() {
    let mut payload = binary_with_length(64);
    payload[0x08..0x0c].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    let syx = encode_syx(&payload);

    let decoded = decode_syx(&syx).unwrap();

    assert_eq!(&decoded.data[0x08..0x0c], &[0xde, 0xad, 0xbe, 0xef]);
    assert_eq!(decoded.checksum, sum_bytes(&decoded.data));
}

#[test]
fn rejects_empty_input() {
    assert_eq!(decode_syx(&[]), Err(SyxError::Empty));
}

#[test]
fn rejects_input_without_sysex_start() {
    assert_eq!(decode_syx(&[0x00, 0x01, 0x02]), Err(SyxError::NotSysEx));
}

fn os_image(code: &[u8]) -> Vec<u8> {
    let mut data = vec![0u8; OS_CODE_OFFSET];
    data[..8].copy_from_slice(b"HD24CODE");
    data.extend_from_slice(code);
    data
}

#[test]
fn encodes_standard_prefix_and_terminator() {
    let syx = encode_syx(b"HD24CODE");

    assert_eq!(&syx[..SYX_HEADER_LEN], &SYX_PREFIX);
    assert_eq!(syx.last(), Some(&SYSEX_END));
}

#[test]
fn encodes_a_partial_final_group() {
    let syx = encode_syx(&[0x81, 0x02, 0x03]);

    assert_eq!(&syx[SYX_HEADER_LEN..], &[0x40, 0x01, 0x02, 0x03, SYSEX_END]);
}

#[test]
fn round_trips_payloads_of_every_short_length() {
    for length in 0..=20 {
        let payload: Vec<u8> = (0..length)
            .map(|index| (index as u8).wrapping_mul(37).wrapping_add(0x80))
            .collect();

        let syx = encode_syx(&payload);
        let decoded = decode_syx(&syx).unwrap();

        assert_eq!(decoded.data, payload, "length {length}");
    }
}

#[test]
fn pads_to_whole_groups_with_zeroes() {
    let mut data = vec![1, 2, 3, 4, 5, 6, 7, 8];
    pad_to_group(&mut data);
    assert_eq!(data.len(), 14);
    assert_eq!(&data[8..], &[0; 6]);

    let mut exact = vec![0u8; 14];
    pad_to_group(&mut exact);
    assert_eq!(exact.len(), 14);
}

#[test]
fn computes_known_official_checksums() {
    let cases = [
        (0x9987_1f54_u32, 0xa0ad_01df_u32),
        (0xa197_1f54_u32, 0x989d_01df_u32),
        (0xb890_47fa_u32, 0x81a3_d939_u32),
    ];

    for (code_sum, expected) in cases {
        let image = os_image(&code_sum.to_be_bytes());
        assert_eq!(os_checksum(&image), Some(expected));
    }
}

#[test]
fn applies_checksum_big_endian_and_is_idempotent() {
    let mut image = os_image(&[0x12, 0x34, 0x56, 0x78]);

    let checksum = apply_os_checksum(&mut image).unwrap();
    assert_eq!(
        &image[OS_CHECKSUM_OFFSET..OS_CHECKSUM_END],
        &checksum.to_be_bytes()
    );

    let again = apply_os_checksum(&mut image).unwrap();
    assert_eq!(again, checksum);
    assert_eq!(
        &image[OS_CHECKSUM_OFFSET..OS_CHECKSUM_END],
        &checksum.to_be_bytes()
    );
}

#[test]
fn checksum_requires_the_code_offset() {
    let mut short = vec![0u8; OS_CODE_OFFSET - 1];

    assert_eq!(os_checksum(&short), None);
    assert_eq!(apply_os_checksum(&mut short), Err(SyxError::TooShort));
}

#[test]
fn sets_length_big_endian() {
    let mut image = vec![0u8; 100];

    let length = set_os_length(&mut image).unwrap();

    assert_eq!(length, 100);
    assert_eq!(&image[LENGTH_OFFSET..LENGTH_END], &100_u32.to_be_bytes());
}

#[test]
fn set_length_rejects_short_input() {
    let mut short = vec![0u8; LENGTH_END - 1];

    assert_eq!(set_os_length(&mut short), Err(SyxError::TooShort));
}

#[test]
fn prepares_an_os_image_for_round_trip() {
    let mut image = os_image(&[0xde, 0xad, 0xbe, 0xef]);
    set_os_length(&mut image).unwrap();
    apply_os_checksum(&mut image).unwrap();

    let syx = encode_syx(&image);
    let decoded = decode_syx(&syx).unwrap();

    assert_eq!(decoded.data, image);
    assert_eq!(decoded.declared_length, Some(image.len() as u32));
}
