use super::*;

#[test]
fn track_slip_labels_show_msec_and_samples() {
    assert_eq!(label(3, 480, 48_000), "Track 03 +10.0 msec (480 samples)");
    assert_eq!(label(24, -240, 48_000), "Track 24 -5.0 msec (-240 samples)");
    assert_eq!(label(1, 0, 48_000), "Track 01 +0.0 msec (0 samples)");
}

#[test]
fn track_slip_msec_uses_the_effective_sample_rate() {
    assert_eq!(effective_rate(44_100), 44_100);
    assert_eq!(effective_rate(48_000), 48_000);
    assert_eq!(effective_rate(96_000), 48_000);
    assert_eq!(label(1, 480, 96_000), "Track 01 +10.0 msec (480 samples)");
}

#[test]
fn track_slip_values_convert_between_units_and_clamp() {
    assert_eq!(samples_from_value(10.0, SlipUnit::Msec, 48_000), 480);
    assert_eq!(samples_from_value(480.0, SlipUnit::Samples, 48_000), 480);
    assert_eq!(samples_from_value(-5.0, SlipUnit::Msec, 48_000), -240);
    assert_eq!(samples_from_value(999.0, SlipUnit::Msec, 48_000), 8_160);
    assert_eq!(samples_from_value(-999.0, SlipUnit::Msec, 48_000), -8_160);
    assert_eq!(samples_from_value(1.0, SlipUnit::Msec, 0), 0);
    assert_eq!(value_from_samples(480, SlipUnit::Msec, 48_000), "10.0");
    assert_eq!(value_from_samples(-480, SlipUnit::Samples, 48_000), "-480");
}

#[test]
fn track_slip_input_parses_signed_numbers() {
    assert_eq!(parse_signed_number("+10.0"), Some(10.0));
    assert_eq!(parse_signed_number("-5"), Some(-5.0));
    assert_eq!(parse_signed_number(" 480 "), Some(480.0));
    assert_eq!(parse_signed_number(""), None);
    assert_eq!(parse_signed_number("abc"), None);
}
