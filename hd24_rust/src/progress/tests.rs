use super::*;

#[test]
fn progress_percent_calculates_and_clamps() {
    let progress = TransferProgress {
        completed_bytes: 1,
        total_bytes: 4,
    };
    assert_eq!(progress.percent(), 25);
    assert_eq!(
        TransferProgress {
            completed_bytes: 9,
            total_bytes: 4
        }
        .percent(),
        100
    );
    assert_eq!(
        TransferProgress {
            completed_bytes: 1,
            total_bytes: 0
        }
        .percent(),
        0
    );
}

#[test]
fn controller_cancel_is_visible_through_clones() {
    let controller = TransferController::new();
    let clone = controller.clone();
    assert!(!controller.is_cancelled());
    clone.cancel();
    assert!(controller.is_cancelled());
}
