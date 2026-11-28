use super::*;

#[test]
fn subsecond_limits_and_labels_follow_cpp_modes() {
    assert_eq!(channel_multiple(44_100), 1);
    assert_eq!(channel_multiple(96_000), 2);
    assert_eq!(effective_rate(96_000), 48_000);
    assert_eq!(subsecond_limit(0, 44_100), 99);
    assert_eq!(subsecond_limit(1, 44_100), 44_100);
    assert_eq!(subsecond_limit(1, 96_000), 48_000);
    assert_eq!(subsecond_limit(2, 96_000), 29);
    assert_eq!(mode_label(0, 44_100), "Sec/100");
    assert_eq!(mode_label(1, 44_100), "Samples");
    assert_eq!(mode_label(1, 96_000), "2*Sams");
    assert_eq!(mode_label(2, 44_100), "Frames");
}

#[test]
fn fields_round_trip_in_frame_mode() {
    let wamples = (2 * 3600 + 3 * 60 + 4) * 44_100 + 14_700;
    let fields = fields_from_wamples(wamples, 44_100, 2);
    assert_eq!(
        fields,
        LocateFields {
            hours: 2,
            minutes: 3,
            seconds: 4,
            subseconds: 10,
        }
    );
    assert_eq!(wamples_from_fields(fields, 44_100, 2, u32::MAX), wamples);
}

#[test]
fn replacing_fields_updates_wamples_and_clamps_to_max() {
    let base = 44_100 * 10 + 14_700;
    let updated = replace_field(base, 44_100, 2, LocateField::Hours, 1, u32::MAX);
    assert_eq!(updated, (3600 + 10) * 44_100 + 14_700);

    let clamped = replace_field(base, 44_100, 2, LocateField::Hours, 10, 100_000);
    assert_eq!(clamped, 100_000);
}

#[test]
fn subsecond_input_is_clamped_to_mode_limit() {
    let base = 10 * 44_100;
    let updated = replace_field(base, 44_100, 0, LocateField::Subseconds, 150, u32::MAX);
    assert_eq!(updated, 10 * 44_100 + 99 * 441);
}

#[test]
fn dialog_name_truncation_matches_cpp_field_limit() {
    assert_eq!(normalize_name("VERSE"), "VERSE");
    assert_eq!(normalize_name("TOOLONGNAME"), "TOOLONGN");
}
