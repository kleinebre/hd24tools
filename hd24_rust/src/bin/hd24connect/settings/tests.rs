use super::*;

fn test_preferences(name: &str) -> Preferences {
    preferences(Root::MEMORY, "HD24Test", name).unwrap()
}

#[test]
fn options_default_to_cpp_dialog_values() {
    let options = Options::default();
    assert_eq!(options.filename_format, "");
    assert_eq!(options.catalog_locpoints, 1);
    assert_eq!(options.catalog_songsize, 1);
    assert_eq!(options.safety_fstmode, 0);
}

#[test]
fn options_round_trip_through_preferences() {
    let mut prefs = test_preferences("options_round_trip");
    let expected = Options {
        filename_format: "<vol>-<s#>".to_owned(),
        catalog_locpoints: 2,
        catalog_songsize: 3,
        safety_fstmode: 1,
    };

    write_options(&mut prefs, &expected);

    assert_eq!(read_options(&mut prefs), expected);
}

#[test]
fn filename_format_falls_back_to_the_cpp_default() {
    assert_eq!(
        filename_format_or_default(""),
        hd24_rust::DEFAULT_FILENAME_FORMAT
    );
    assert_eq!(filename_format_or_default("<vol>"), "<vol>");
}

#[test]
fn parse_choice_setting_rejects_bad_values_and_clamps_high_values() {
    assert_eq!(parse_choice_setting("2", 1, 2), 2);
    assert_eq!(parse_choice_setting("9", 1, 2), 2);
    assert_eq!(parse_choice_setting("x", 1, 2), 1);
    assert_eq!(parse_choice_setting("", 3, 2), 3);
}

#[test]
fn drive_write_enabled_defaults_to_read_only() {
    let mut prefs = test_preferences("drive_write_default");
    assert!(!read_drive_write_enabled(&mut prefs));
}

#[test]
fn drive_write_enabled_round_trips_through_preferences() {
    let mut prefs = test_preferences("drive_write_round_trip");
    write_drive_write_enabled(&mut prefs, true);
    assert!(read_drive_write_enabled(&mut prefs));
    write_drive_write_enabled(&mut prefs, false);
    assert!(!read_drive_write_enabled(&mut prefs));
}

#[test]
fn auto_save_pending_changes_defaults_to_true() {
    let mut prefs = test_preferences("auto_save_pending_default");
    assert!(read_auto_save_pending_changes(&mut prefs));
}

#[test]
fn auto_save_pending_changes_round_trips_through_preferences() {
    let mut prefs = test_preferences("auto_save_pending_round_trip");
    write_auto_save_pending_changes(&mut prefs, false);
    assert!(!read_auto_save_pending_changes(&mut prefs));
    write_auto_save_pending_changes(&mut prefs, true);
    assert!(read_auto_save_pending_changes(&mut prefs));
}

#[test]
fn last_active_drive_defaults_to_unset_and_round_trips() {
    let mut prefs = test_preferences("last_active_drive");
    assert_eq!(read_last_active_drive(&mut prefs), LastActiveDrive::Unset);

    write_last_active_drive(&mut prefs, LastActiveDrive::Drive(1));
    assert_eq!(
        read_last_active_drive(&mut prefs),
        LastActiveDrive::Drive(1)
    );

    write_last_active_drive(&mut prefs, LastActiveDrive::None);
    assert_eq!(read_last_active_drive(&mut prefs), LastActiveDrive::None);
}

#[test]
fn drive_sources_round_trip_independently() {
    let mut prefs = test_preferences("drive_sources");
    let first = PathBuf::from("/images/first.h24");
    let second = PathBuf::from("/dev/sdb");

    assert_eq!(read_drive_source(&mut prefs, 0), None);
    assert_eq!(read_drive_source(&mut prefs, 1), None);

    write_drive_source(&mut prefs, 0, &first);
    write_drive_source(&mut prefs, 1, &second);
    assert_eq!(read_drive_source(&mut prefs, 0), Some(first));
    assert_eq!(read_drive_source(&mut prefs, 1), Some(second));

    write_drive_source(&mut prefs, 0, Path::new(""));
    assert_eq!(read_drive_source(&mut prefs, 0), None);
    assert_eq!(
        read_drive_source(&mut prefs, 1),
        Some(PathBuf::from("/dev/sdb"))
    );
}

#[test]
fn directory_preferences_round_trip_and_ignore_missing_dirs() {
    let mut prefs = test_preferences("dir_round_trip");
    let dir = std::env::temp_dir();
    let missing = dir.join("hd24connect_missing_dir_for_test");
    write_dir(&mut prefs, "open_image", &dir);
    assert_eq!(read_dir(&mut prefs, "open_image"), Some(dir.clone()));
    write_dir(&mut prefs, "open_image", &missing);
    assert_eq!(read_dir(&mut prefs, "open_image"), None);
}
