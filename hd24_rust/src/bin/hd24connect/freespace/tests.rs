use super::*;

#[test]
fn under_one_hour_shows_whole_minutes() {
    let display = FreeSpaceDisplay::from_seconds(0);
    assert_eq!(
        display,
        FreeSpaceDisplay {
            left: 0,
            right: 0,
            unit: FreeSpaceUnit::Minutes,
            decimal_point: false,
        }
    );
    assert_eq!(FreeSpaceDisplay::from_seconds(59).right, 0);
    assert_eq!(FreeSpaceDisplay::from_seconds(60).left, 0);
    assert_eq!(FreeSpaceDisplay::from_seconds(60).right, 1);
    assert_eq!(FreeSpaceDisplay::from_seconds(3599).left, 5);
    assert_eq!(FreeSpaceDisplay::from_seconds(3599).right, 9);
}

#[test]
fn one_to_ten_hours_shows_fractional_hours() {
    let display = FreeSpaceDisplay::from_seconds(3600);
    assert_eq!(display.unit, FreeSpaceUnit::Hours);
    assert!(display.decimal_point);
    assert_eq!((display.left, display.right), (1, 0));
    assert_eq!(
        {
            let display = FreeSpaceDisplay::from_seconds(3960);
            (display.left, display.right)
        },
        (1, 1)
    );
    let display = FreeSpaceDisplay::from_seconds(35_999);
    assert_eq!((display.left, display.right), (9, 9));
}

#[test]
fn ten_hours_and_above_shows_whole_hours() {
    let display = FreeSpaceDisplay::from_seconds(36_000);
    assert_eq!(display.unit, FreeSpaceUnit::Hours);
    assert!(!display.decimal_point);
    assert_eq!((display.left, display.right), (1, 0));

    let display = FreeSpaceDisplay::from_seconds(99 * 3600);
    assert_eq!((display.left, display.right), (9, 9));

    let display = FreeSpaceDisplay::from_seconds(1_000 * 3600);
    assert_eq!((display.left, display.right), (9, 9));
}

#[test]
fn free_bytes_use_the_catalog_time_formula() {
    let one_hour = 3 * 48_000 * 24 * 3600;
    let display = FreeSpaceDisplay::from_free_bytes(one_hour, 48_000, 24);
    assert_eq!(display.unit, FreeSpaceUnit::Hours);
    assert!(display.decimal_point);
    assert_eq!((display.left, display.right), (1, 0));
    assert_eq!(
        FreeSpaceDisplay::from_free_bytes(one_hour, 0, 24).unit,
        FreeSpaceUnit::Minutes
    );
}
