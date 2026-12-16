use super::*;

fn ones(bits: &[u8; LTC_BITS]) -> usize {
    bits.iter().copied().map(usize::from).sum()
}

#[test]
fn zero_frame_uses_standard_sync_word_and_polarity() {
    let frame = LtcFrame::from_timecode(Timecode::default(), FrameRate::Fps30).unwrap();

    assert_eq!(&frame.bits[64..80], &LTC_SYNC_WORD);
    assert_eq!(&frame.bits[0..4], &[0, 0, 0, 0]);
    assert_eq!(frame.bits[27], 1);
    assert_eq!(ones(&frame.bits) % 2, 0);
}

#[test]
fn bcd_time_address_is_lsb_first_per_digit() {
    let frame =
        LtcFrame::from_timecode(Timecode::new(12, 34, 56, 17).unwrap(), FrameRate::Fps30).unwrap();

    assert_eq!(&frame.bits[0..4], &[1, 1, 1, 0]);
    assert_eq!(&frame.bits[8..10], &[1, 0]);
    assert_eq!(&frame.bits[16..20], &[0, 1, 1, 0]);
    assert_eq!(&frame.bits[24..27], &[1, 0, 1]);
    assert_eq!(&frame.bits[32..36], &[0, 0, 1, 0]);
    assert_eq!(&frame.bits[40..43], &[1, 1, 0]);
    assert_eq!(&frame.bits[48..52], &[0, 1, 0, 0]);
    assert_eq!(&frame.bits[56..58], &[1, 0]);
    assert_eq!(&frame.bits[64..80], &LTC_SYNC_WORD);
    assert_eq!(ones(&frame.bits) % 2, 0);
}

#[test]
fn polarity_correction_tracks_the_number_of_zero_bits() {
    let zero = LtcFrame::from_timecode(Timecode::default(), FrameRate::Fps30).unwrap();
    let one =
        LtcFrame::from_timecode(Timecode::new(0, 0, 0, 1).unwrap(), FrameRate::Fps30).unwrap();

    assert_eq!(zero.bits[27], 1);
    assert_eq!(one.bits[27], 0);
    assert_eq!(ones(&one.bits) % 2, 0);
}

#[test]
fn user_nibbles_occupy_the_eight_binary_groups() {
    let frame = LtcFrame::new(
        Timecode::default(),
        FrameRate::Fps30,
        [1, 2, 3, 4, 5, 6, 7, 8],
    )
    .unwrap();

    assert_eq!(&frame.bits[4..8], &[1, 0, 0, 0]);
    assert_eq!(&frame.bits[12..16], &[0, 1, 0, 0]);
    assert_eq!(&frame.bits[20..24], &[1, 1, 0, 0]);
    assert_eq!(&frame.bits[28..32], &[0, 0, 1, 0]);
    assert_eq!(&frame.bits[36..40], &[1, 0, 1, 0]);
    assert_eq!(&frame.bits[44..48], &[0, 1, 1, 0]);
    assert_eq!(&frame.bits[52..56], &[1, 1, 1, 0]);
    assert_eq!(&frame.bits[60..64], &[0, 0, 0, 1]);
    assert_eq!(ones(&frame.bits) % 2, 0);
}

#[test]
fn twenty_five_frame_mode_moves_polarity_to_bit_59() {
    let frame = LtcFrame::from_timecode(Timecode::default(), FrameRate::Fps25).unwrap();

    assert_eq!(frame.bits[27], 0);
    assert_eq!(frame.bits[59], 1);
    assert_eq!(ones(&frame.bits) % 2, 0);
}

#[test]
fn rejects_invalid_inputs() {
    assert!(matches!(
        Timecode::new(24, 0, 0, 0),
        Err(SmpteError::InvalidTimecode)
    ));
    assert!(matches!(
        Timecode::new(0, 60, 0, 0),
        Err(SmpteError::InvalidTimecode)
    ));
    assert!(matches!(
        Timecode::new(0, 0, 60, 0),
        Err(SmpteError::InvalidTimecode)
    ));
    assert!(matches!(
        Timecode::new(0, 0, 0, 30),
        Err(SmpteError::InvalidTimecode)
    ));
    assert!(matches!(
        LtcFrame::from_timecode(Timecode::new(0, 0, 0, 29).unwrap(), FrameRate::Fps25),
        Err(SmpteError::InvalidTimecode)
    ));
    assert!(matches!(
        LtcFrame::new(Timecode::default(), FrameRate::Fps30, [16; 8]),
        Err(SmpteError::InvalidUserBits)
    ));
    assert!(matches!(
        LtcGenerator::new(0, FrameRate::Fps30),
        Err(SmpteError::InvalidSampleRate)
    ));
}

#[test]
fn frame_numbers_use_exact_fractional_arithmetic() {
    assert_eq!(
        timecode_at_sample(0, 48_000, FrameRate::Fps30).unwrap(),
        Timecode::new(0, 0, 0, 0).unwrap()
    );
    assert_eq!(
        timecode_at_sample(1_599, 48_000, FrameRate::Fps30).unwrap(),
        Timecode::new(0, 0, 0, 0).unwrap()
    );
    assert_eq!(
        timecode_at_sample(1_600, 48_000, FrameRate::Fps30).unwrap(),
        Timecode::new(0, 0, 0, 1).unwrap()
    );
    assert_eq!(
        timecode_at_sample(48_000, 48_000, FrameRate::Fps30).unwrap(),
        Timecode::new(0, 0, 1, 0).unwrap()
    );
    assert_eq!(
        timecode_at_sample(1_469, 44_100, FrameRate::Fps30).unwrap(),
        Timecode::new(0, 0, 0, 0).unwrap()
    );
    assert_eq!(
        timecode_at_sample(1_470, 44_100, FrameRate::Fps30).unwrap(),
        Timecode::new(0, 0, 0, 1).unwrap()
    );
    assert_eq!(
        timecode_at_sample(2_939, 88_200, FrameRate::Fps30).unwrap(),
        Timecode::new(0, 0, 0, 0).unwrap()
    );
    assert_eq!(
        timecode_at_sample(2_940, 88_200, FrameRate::Fps30).unwrap(),
        Timecode::new(0, 0, 0, 1).unwrap()
    );
}

#[test]
fn bit_index_stays_inside_the_frame_at_all_hd24_rates() {
    for rate in [44_100u32, 48_000, 88_200, 96_000] {
        let samples_per_frame = u64::from(rate / 30);
        let last = sample_position(samples_per_frame - 1, rate, FrameRate::Fps30).unwrap();
        let first = sample_position(samples_per_frame, rate, FrameRate::Fps30).unwrap();
        assert_eq!(last.bit, 79);
        assert_eq!(last.frame, 0);
        assert_eq!(first.bit, 0);
        assert_eq!(first.frame, 1);
    }
}

#[test]
fn bit_cells_align_to_exact_sample_boundaries_at_48k() {
    let position = |sample| sample_position(sample, 48_000, FrameRate::Fps30).unwrap();

    assert_eq!(position(0).bit, 0);
    assert!(position(0).first_half);
    assert!(position(9).first_half);
    assert!(!position(10).first_half);
    assert!(!position(19).first_half);
    assert_eq!(position(20).bit, 1);
    assert!(position(20).first_half);
    assert_eq!(position(1_580).bit, 79);
    assert_eq!(position(1_600).bit, 0);
}

#[test]
fn biphase_mark_toggles_at_boundaries_and_mid_bit_for_ones() {
    let level = |sample| level_at_sample(sample, 48_000, FrameRate::Fps30).unwrap();

    assert_eq!(level(0), level(10));
    assert_ne!(level(19), level(20));
    assert_ne!(level(540), level(550));
    assert_ne!(level(550), level(560));
}

#[test]
fn generator_yields_a_complete_biphase_frame() {
    let generator = LtcGenerator::new(48_000, FrameRate::Fps30).unwrap();
    let values: Vec<i32> = generator.take(1_600).collect();

    assert_eq!(values.len(), 1_600);
    assert!(
        values
            .iter()
            .all(|value| *value == LTC_AMPLITUDE || *value == -LTC_AMPLITUDE)
    );
    assert_eq!(values[0], LTC_AMPLITUDE);
    assert!(values[..20].iter().all(|value| *value == LTC_AMPLITUDE));
    assert!(values[20..40].iter().all(|value| *value == -LTC_AMPLITUDE));
}

#[test]
fn sample_value_maps_level_to_bipolar_amplitude() {
    assert_eq!(sample_value(false), -2_000_000);
    assert_eq!(sample_value(true), 2_000_000);
}

#[test]
fn frame_numbers_wrap_after_twenty_four_hours() {
    let frame = 30u64 * 60 * 60 * 24;

    assert_eq!(
        Timecode::from_frame_number(frame, FrameRate::Fps30),
        Timecode::default()
    );
    assert_eq!(
        Timecode::from_frame_number(u64::MAX, FrameRate::Fps30),
        Timecode::new(9, 2, 0, 15).unwrap()
    );
}

#[test]
fn timecode_converts_to_its_frame_number() {
    let timecode = Timecode::new(1, 2, 3, 4).unwrap();

    assert_eq!(timecode.to_frame_number(FrameRate::Fps30), 111_694);
    assert_eq!(
        Timecode::from_frame_number(111_694, FrameRate::Fps30),
        timecode
    );
}

#[test]
fn generator_starts_at_the_requested_timecode() {
    let start = Timecode::new(0, 0, 1, 0).unwrap();
    let generator = LtcGenerator::with_start_timecode(48_000, FrameRate::Fps30, start).unwrap();
    let generated: Vec<i32> = generator.take(1_600).collect();
    let expected: Vec<i32> = LtcGenerator::new(48_000, FrameRate::Fps30)
        .unwrap()
        .skip(48_000)
        .take(1_600)
        .collect();

    assert_eq!(generated, expected);
}
