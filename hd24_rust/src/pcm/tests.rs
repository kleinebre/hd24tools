use super::*;

#[test]
fn decodes_signed_big_endian_samples() {
    assert_eq!(decode_be_sample(&[0x00, 0x00, 0x00], 24), Some(0));
    assert_eq!(decode_be_sample(&[0x7f, 0xff, 0xff], 24), Some(8_388_607));
    assert_eq!(decode_be_sample(&[0x80, 0x00, 0x00], 24), Some(-8_388_608));
    assert_eq!(decode_be_sample(&[0xff, 0xff, 0xff], 24), Some(-1));
    assert_eq!(decode_be_sample(&[0x12, 0x34], 16), Some(0x1234));
    assert_eq!(decode_be_sample(&[0x80, 0x00], 16), Some(-32_768));
    assert_eq!(
        decode_be_sample(&[0x12, 0x34, 0x56, 0x78], 32),
        Some(0x1234_5678)
    );
}

#[test]
fn decodes_little_endian_samples_for_import() {
    assert_eq!(decode_sample(&[0x00, 0x00], 16, true), Some(0));
    assert_eq!(decode_sample(&[0xff, 0xff], 16, true), Some(-1));
    assert_eq!(
        decode_sample(&[0x56, 0x34, 0x12], 24, true),
        Some(0x12_3456)
    );
    assert_eq!(
        decode_sample(&[0x00, 0x00, 0x80], 24, true),
        Some(-8_388_608)
    );
    assert_eq!(
        decode_sample(&[0x78, 0x56, 0x34, 0x12], 32, true),
        Some(0x1234_5678)
    );
}

#[test]
fn rejects_unsupported_and_short_samples() {
    assert_eq!(decode_be_sample(&[0, 0], 8), None);
    assert_eq!(decode_be_sample(&[0, 0], 24), None);
    assert!(!encode_le_sample(0, 8, &mut [0; 2]));
    assert!(!encode_le_sample(0, 16, &mut [0; 1]));
}

#[test]
fn encodes_little_endian_samples() {
    let mut output = [0u8; 3];
    assert!(encode_le_sample(0x12_3456, 24, &mut output));
    assert_eq!(output, [0x56, 0x34, 0x12]);

    let mut output = [0u8; 2];
    assert!(encode_le_sample(-2, 16, &mut output));
    assert_eq!(output, (-2i16).to_le_bytes());

    let mut output = [0u8; 4];
    assert!(encode_le_sample(0x1234_5678, 32, &mut output));
    assert_eq!(output, 0x1234_5678i32.to_le_bytes());
}

#[test]
fn encodes_big_endian_samples() {
    let mut output = [0u8; 3];
    assert!(encode_be_sample(0x12_3456, 24, &mut output));
    assert_eq!(output, [0x12, 0x34, 0x56]);
    assert!(!encode_be_sample(0, 8, &mut output));
}

#[test]
fn converts_24_bit_big_endian_to_little_endian() {
    let input = [0x12, 0x34, 0x56, 0xff, 0xff, 0xff];
    let output = convert_be_to_le(&input, 24, 24).unwrap();
    assert_eq!(output, [0x56, 0x34, 0x12, 0xff, 0xff, 0xff]);
}

#[test]
fn converts_between_sample_widths() {
    let input = [0x12, 0x34, 0x56];
    let output = convert_be_to_le(&input, 24, 16).unwrap();
    assert_eq!(output, 0x1234i16.to_le_bytes());

    let output = convert_be_to_le(&input, 24, 32).unwrap();
    assert_eq!(output, 0x1234_5600i32.to_le_bytes());

    let input = [0x12, 0x34];
    let output = convert_be_to_le(&input, 16, 24).unwrap();
    assert_eq!(output, [0x00, 0x34, 0x12]);
}

#[test]
fn converts_between_big_endian_sample_widths() {
    let input = [0x12, 0x34, 0x56];
    assert_eq!(
        convert_be_to_be(&input, 24, 24).unwrap(),
        [0x12, 0x34, 0x56]
    );
    assert_eq!(convert_be_to_be(&input, 24, 16).unwrap(), [0x12, 0x34]);
    let input = [0x12, 0x34];
    assert_eq!(
        convert_be_to_be(&input, 16, 24).unwrap(),
        [0x12, 0x34, 0x00]
    );
}

#[test]
fn converts_into_a_reusable_output_buffer() {
    let input = [0x12, 0x34, 0x56, 0xff, 0xff, 0xff];
    let mut output = vec![0xaa; 16];
    convert_be_to_le_into(&input, 24, 24, &mut output).unwrap();
    assert_eq!(output, [0x56, 0x34, 0x12, 0xff, 0xff, 0xff]);
    let capacity = output.capacity();

    convert_be_to_be_into(&input, 24, 24, &mut output).unwrap();

    assert_eq!(output, input);
    assert_eq!(output.len(), input.len());
    assert_eq!(output.capacity(), capacity);
}

#[test]
fn conversion_into_rejects_bad_input_without_changing_output() {
    let mut output = vec![0xaa; 6];
    assert!(matches!(
        convert_be_to_le_into(&[0, 0], 24, 24, &mut output),
        Err(PcmError::NotSampleAligned { .. })
    ));
    assert_eq!(output, [0xaa; 6]);
    assert!(matches!(
        convert_be_to_le_into(&[0, 0, 0], 24, 8, &mut output),
        Err(PcmError::UnsupportedBits(8))
    ));
    assert_eq!(output, [0xaa; 6]);
}

#[test]
fn rejects_misaligned_and_unsupported_input() {
    assert!(matches!(
        convert_be_to_le(&[0, 0], 24, 24),
        Err(PcmError::NotSampleAligned { .. })
    ));
    assert!(matches!(
        convert_be_to_le(&[0, 0, 0], 24, 8),
        Err(PcmError::UnsupportedBits(8))
    ));
}
