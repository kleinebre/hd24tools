use super::*;

#[test]
fn new_state_starts_stopped_at_zero() {
    let recorder = RecorderState::new(24, 48_000);

    assert_eq!(recorder.transport, TransportState::Stopped);
    assert_eq!(recorder.position_wample, 0);
    assert_eq!(recorder.song_wamples, 48_000);
    assert_eq!(recorder.sample_rate, 48_000);
    assert_eq!(recorder.armed.len(), 24);
    assert!(recorder.armed.iter().all(|armed| !armed));
    assert!(!recorder.loop_enabled);
}

#[test]
fn play_and_seek_clamp_position_to_song() {
    let mut recorder = RecorderState::new(2, 48_000);

    recorder.play();
    assert_eq!(recorder.transport, TransportState::Playing);

    recorder.seek(96_000);
    assert_eq!(recorder.position_wample, 48_000);

    recorder.seek(10);
    assert_eq!(recorder.position_wample, 10);

    recorder.stop();
    assert_eq!(recorder.transport, TransportState::Stopped);
}

#[test]
fn advance_stops_at_song_end() {
    let mut recorder = RecorderState::new(2, 48_000);
    recorder.play();

    recorder.advance(47_999);
    assert_eq!(recorder.position_wample, 47_999);
    assert_eq!(recorder.transport, TransportState::Playing);

    recorder.advance(1);
    assert_eq!(recorder.position_wample, 48_000);
    assert_eq!(recorder.transport, TransportState::Stopped);
}

#[test]
fn loop_wraps_position_within_loop_bounds() {
    let mut recorder = RecorderState::new(2, 48_000);
    recorder.set_loop(100, 200, true).unwrap();
    recorder.play();
    recorder.seek(190);

    recorder.advance(20);
    assert_eq!(recorder.position_wample, 110);
    assert_eq!(recorder.transport, TransportState::Playing);
}

#[test]
fn set_loop_validates_bounds() {
    let mut recorder = RecorderState::new(2, 48_000);

    assert_eq!(
        recorder.set_loop(200, 100, true),
        Err(RecorderError::InvalidLoop {
            start: 200,
            end: 100
        })
    );
    assert_eq!(
        recorder.set_loop(0, 96_000, true),
        Err(RecorderError::InvalidLoop {
            start: 0,
            end: 96_000
        })
    );
    assert!(recorder.set_loop(0, 100, true).is_ok());
}

#[test]
fn arm_toggles_track_and_rejects_invalid_index() {
    let mut recorder = RecorderState::new(2, 48_000);

    recorder.set_arm(0, true).unwrap();
    assert!(recorder.armed[0]);
    recorder.toggle_arm(1).unwrap();
    assert!(recorder.armed[1]);
    assert_eq!(
        recorder.set_arm(2, true),
        Err(RecorderError::InvalidTrack(2))
    );
}

#[test]
fn set_song_length_clamps_position_and_loop() {
    let mut recorder = RecorderState::new(2, 48_000);
    recorder.set_loop(100, 400, true).unwrap();
    recorder.seek(350);

    recorder.set_song_length(200);

    assert_eq!(recorder.song_wamples, 200);
    assert_eq!(recorder.position_wample, 200);
    assert_eq!(recorder.loop_start, 100);
    assert_eq!(recorder.loop_end, 200);
}

#[test]
fn arming_is_limited_to_logical_channels() {
    let mut recorder = RecorderState::new(4, 48_000);
    recorder.set_logical_channels(2);

    recorder.toggle_arm(0).unwrap();
    recorder.toggle_arm(1).unwrap();
    assert_eq!(recorder.armed, vec![true, true, false, false]);

    assert_eq!(
        recorder.set_arm(2, true),
        Err(RecorderError::InvalidTrack(2))
    );
    assert_eq!(recorder.toggle_arm(3), Err(RecorderError::InvalidTrack(3)));
}

#[test]
fn arm_range_is_inclusive_and_clamped_to_logical_channels() {
    let mut recorder = RecorderState::new(6, 48_000);
    recorder.set_logical_channels(5);

    recorder.set_arm_range(1, 3, true);
    assert_eq!(recorder.armed, vec![false, true, true, true, false, false]);

    recorder.set_arm_range(4, 2, false);
    assert_eq!(
        recorder.armed,
        vec![false, true, false, false, false, false]
    );

    recorder.set_arm_range(3, 9, true);
    assert_eq!(recorder.armed, vec![false, true, false, true, true, false]);
}

#[test]
fn monitoring_matrix_matches_cpp_auto_and_all_input() {
    let mut recorder = RecorderState::new(4, 48_000);
    recorder.set_logical_channels(2);
    recorder.set_arm(0, true).unwrap();

    assert!(recorder.is_track_monitoring_input(0));
    assert!(!recorder.is_track_monitoring_input(1));
    assert!(!recorder.is_track_monitoring_input(2));

    recorder.play();
    recorder.set_auto_input(true);
    assert!(!recorder.is_track_monitoring_input(0));

    recorder.set_all_input(true);
    assert!(recorder.is_track_monitoring_input(0));
    assert!(recorder.is_track_monitoring_input(1));

    recorder.set_all_input(false);
    recorder.stop();
    assert!(recorder.is_track_monitoring_input(0));
}

#[test]
fn auto_and_all_input_toggle_independently() {
    let mut recorder = RecorderState::new(2, 48_000);

    assert!(recorder.toggle_auto_input());
    assert!(recorder.auto_input);
    assert!(recorder.toggle_all_input());
    assert!(recorder.all_input);

    assert!(!recorder.toggle_auto_input());
    assert!(!recorder.auto_input);
    assert!(recorder.all_input);
}

#[test]
fn auto_rec_toggle_defaults_off_and_toggles_independently() {
    let mut recorder = RecorderState::new(2, 48_000);

    assert!(!recorder.auto_rec);
    assert!(recorder.toggle_auto_rec());
    assert!(recorder.auto_rec);
    assert!(!recorder.auto_input);
    assert!(!recorder.all_input);

    recorder.set_auto_input(true);
    assert!(recorder.auto_rec);
    assert!(!recorder.toggle_auto_rec());
    assert!(!recorder.auto_rec);
    assert!(recorder.auto_input);
}

#[test]
fn arm_all_dot_arms_then_clears_logical_channels() {
    let mut recorder = RecorderState::new(24, 48_000);
    recorder.set_logical_channels(3);

    assert!(recorder.arm_all_or_clear());
    assert_eq!(
        recorder.armed.iter().take(3).copied().collect::<Vec<_>>(),
        vec![true, true, true]
    );
    assert!(!recorder.armed[3]);

    assert!(!recorder.arm_all_or_clear());
    assert!(recorder.armed.iter().all(|armed| !armed));
}
