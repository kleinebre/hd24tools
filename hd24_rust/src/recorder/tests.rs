use super::*;
use crate::mount_speed::required_capture_bytes_per_second;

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
fn drive_max_stall_round_trips_through_state() {
    let mut recorder = RecorderState::new(2, 48_000);

    assert_eq!(recorder.drive_max_stall(), std::time::Duration::ZERO);

    recorder.set_drive_max_stall(std::time::Duration::from_millis(250));

    assert_eq!(
        recorder.drive_max_stall(),
        std::time::Duration::from_millis(250)
    );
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
fn play_before_loop_start_continues_from_playhead() {
    let mut recorder = RecorderState::new(2, 48_000);
    recorder.set_song_length(1_000);
    recorder.set_loop(400, 800, true).unwrap();
    recorder.seek(100);

    recorder.play();
    recorder.advance(10);

    assert_eq!(recorder.position_wample, 110);
    assert_eq!(recorder.transport, TransportState::Playing);

    recorder.advance(690);

    assert_eq!(recorder.position_wample, 400);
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
fn set_loop_syncs_auto_play_and_return() {
    let mut recorder = RecorderState::new(2, 48_000);
    recorder.set_loop_enabled(true);

    recorder.set_loop(100, 200, false).unwrap();

    assert!(!recorder.loop_enabled);
    assert!(!recorder.auto_play);
    assert!(!recorder.auto_return);

    recorder.set_loop(100, 200, true).unwrap();

    assert!(recorder.loop_enabled);
    assert!(recorder.auto_play);
    assert!(recorder.auto_return);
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

fn recording_state() -> RecorderState {
    let mut recorder = RecorderState::new(4, 48_000);
    recorder.set_song_length(48_000);
    recorder.set_writable(true);
    recorder.set_input_available(true);
    recorder.set_drive_bytes_per_second(required_capture_bytes_per_second(96_000, 24));
    recorder.set_arm(0, true).unwrap();
    recorder.set_arm(1, true).unwrap();
    recorder
}

#[test]
fn new_state_starts_with_recording_disabled_and_default_routing() {
    let recorder = RecorderState::new(4, 48_000);

    assert!(!recorder.record_ready);
    assert!(!recorder.recording);
    assert!(!recorder.punch_enabled);
    assert!(!recorder.rehearsal);
    assert_eq!(recorder.punch_in_wample, 0);
    assert_eq!(recorder.punch_out_wample, 48_000);
    assert_eq!(recorder.input_routing, InputRoutingPreset::LeftOddRightEven);
}

#[test]
fn record_ready_requires_writable_source_and_input() {
    let mut recorder = recording_state();
    recorder.set_writable(false);

    assert!(recorder.set_record(true).is_err());
    assert!(!recorder.record_ready);

    recorder.set_writable(true);
    recorder.set_write_protected(true);
    assert!(recorder.set_record(true).is_err());
    assert!(!recorder.record_ready);

    recorder.set_write_protected(false);
    recorder.set_input_available(false);
    assert!(recorder.set_record(true).is_err());
    assert!(!recorder.record_ready);

    recorder.set_input_available(true);
    recorder.set_record(true).unwrap();
    assert!(recorder.record_ready);
}

#[test]
fn record_ready_requires_sufficient_drive_speed() {
    let mut recorder = recording_state();
    recorder.set_drive_bytes_per_second(0);

    let error = recorder.set_record(true).err().unwrap();

    assert!(matches!(error, RecorderError::DriveTooSlow { .. }));
    assert!(!recorder.record_ready);

    recorder.set_drive_bytes_per_second(required_capture_bytes_per_second(96_000, 24));
    recorder.set_record(true).unwrap();
    assert!(recorder.record_ready);
}

#[test]
fn record_ready_can_precede_arming_and_does_not_start_transport() {
    let mut recorder = recording_state();
    recorder.set_all_armed(false);

    recorder.set_record(true).unwrap();

    assert!(recorder.record_ready);
    assert_eq!(recorder.transport, TransportState::Stopped);
    assert!(!recorder.recording);
}

#[test]
fn record_ready_toggles_off_before_play() {
    let mut recorder = recording_state();

    recorder.set_record(true).unwrap();
    recorder.set_record(false).unwrap();

    assert!(!recorder.record_ready);
    assert!(!recorder.recording);
}

#[test]
fn record_with_no_armed_tracks_does_not_capture() {
    let mut recorder = recording_state();
    recorder.set_all_armed(false);
    recorder.set_record(true).unwrap();

    recorder.play();

    assert!(recorder.record_ready);
    assert!(!recorder.recording);
}

#[test]
fn rec_during_playback_punches_in_and_out_without_stopping_transport() {
    let mut recorder = recording_state();
    recorder.play();
    recorder.seek(100);

    recorder.set_record(true).unwrap();
    assert!(recorder.recording);
    assert_eq!(recorder.punch_in_wample, 100);

    recorder.advance(50);
    recorder.set_record(false).unwrap();

    assert!(!recorder.recording);
    assert!(!recorder.record_ready);
    assert_eq!(recorder.transport, TransportState::Playing);
    assert_eq!(recorder.punch_out_wample, 150);
    assert!(recorder.armed[0]);
    assert!(recorder.armed[1]);

    recorder.seek(200);
    recorder.set_record(true).unwrap();
    assert!(recorder.recording);
    assert_eq!(recorder.punch_in_wample, 200);
}

#[test]
fn record_ready_then_play_starts_manual_capture_immediately() {
    let mut recorder = recording_state();
    recorder.set_record(true).unwrap();

    recorder.play();

    assert_eq!(recorder.transport, TransportState::Playing);
    assert!(recorder.recording);
}

#[test]
fn stop_finalizes_take_and_clears_record_ready() {
    let mut recorder = recording_state();
    recorder.set_record(true).unwrap();
    recorder.play();

    recorder.stop();

    assert_eq!(recorder.transport, TransportState::Stopped);
    assert!(!recorder.recording);
    assert!(!recorder.record_ready);
    assert!(recorder.armed[0]);
}

#[test]
fn restore_user_state_keeps_fresh_metadata_and_operator_settings() {
    let mut previous = RecorderState::new(4, 48_000);
    previous.set_song_length(48_000);
    previous.set_arm(0, true).unwrap();
    previous.set_arm(2, true).unwrap();
    previous
        .set_track_input(1, TrackInputSource::JackPort(5))
        .unwrap();
    previous.set_routing(InputRoutingPreset::LeftOnly);
    previous.set_auto_input(true);
    previous.set_all_input(true);
    previous.set_auto_rec(true);
    previous.set_rehearsal(true);
    previous.set_punch_enabled(true);
    previous.set_loop(100, 400, true).unwrap();
    previous.seek(6_000);

    let mut fresh = RecorderState::new(4, 96_000);
    fresh.set_punch_in(1_000);
    assert!(fresh.set_punch_out(2_000));
    fresh.set_writable(true);

    fresh.restore_user_state(&previous);

    assert_eq!(fresh.position_wample, 6_000);
    assert_eq!(fresh.song_wamples, 96_000);
    assert_eq!(fresh.sample_rate, 96_000);
    assert_eq!(fresh.punch_in_wample, 1_000);
    assert_eq!(fresh.punch_out_wample, 2_000);
    assert!(fresh.writable);
    assert_eq!(fresh.input_routing, InputRoutingPreset::LeftOnly);
    assert_eq!(
        fresh.input_source_for_track(1),
        TrackInputSource::JackPort(5)
    );
    assert!(fresh.auto_input);
    assert!(fresh.all_input);
    assert!(fresh.auto_rec);
    assert!(fresh.rehearsal);
    assert!(fresh.punch_enabled);
    assert!(fresh.loop_enabled);
    assert_eq!(fresh.loop_start, 100);
    assert_eq!(fresh.loop_end, 400);
    assert!(fresh.armed[0]);
    assert!(!fresh.armed[1]);
    assert!(fresh.armed[2]);
}

#[test]
fn restore_user_state_clamps_position_and_loop_to_new_song_length() {
    let mut previous = RecorderState::new(2, 48_000);
    previous.set_song_length(100_000);
    previous.seek(90_000);
    previous.set_loop(40_000, 90_000, true).unwrap();

    let mut fresh = RecorderState::new(2, 48_000);
    fresh.set_song_length(50_000);
    fresh.restore_user_state(&previous);

    assert_eq!(fresh.position_wample, 50_000);
    assert_eq!(fresh.loop_start, 40_000);
    assert_eq!(fresh.loop_end, 50_000);

    let mut shorter = RecorderState::new(2, 48_000);
    shorter.set_song_length(20_000);
    shorter.restore_user_state(&previous);

    assert_eq!(shorter.position_wample, 20_000);
    assert_eq!(shorter.loop_start, 20_000);
    assert_eq!(shorter.loop_end, 20_000);
    assert!(!shorter.loop_enabled);
}

#[test]
fn auto_rec_captures_only_inside_the_punch_window() {
    let mut recorder = recording_state();
    recorder.set_punch_in(100);
    recorder.set_punch_out(200);
    recorder.set_auto_rec(true);
    recorder.set_record(true).unwrap();
    recorder.seek(90);
    recorder.play();

    recorder.advance(10);
    assert!(recorder.recording);
    recorder.advance(99);
    assert!(recorder.recording);
    recorder.advance(1);
    assert!(!recorder.recording);
    assert!(!recorder.record_ready);
    assert!(recorder.auto_rec);
}

#[test]
fn auto_rec_starts_immediately_after_punch_in_but_ignores_record_after_punch_out() {
    let mut recorder = recording_state();
    recorder.set_punch_in(100);
    recorder.set_punch_out(200);
    recorder.set_auto_rec(true);
    recorder.set_record(true).unwrap();
    recorder.seek(140);
    recorder.play();

    assert!(recorder.recording);

    recorder.seek(210);
    recorder.advance(1);
    assert!(!recorder.recording);

    recorder.set_record(true).unwrap();
    assert!(!recorder.recording);
}

#[test]
fn auto_rec_with_loop_uses_intersection_of_loop_and_punch_windows() {
    let mut recorder = recording_state();
    recorder.set_loop(50, 180, true).unwrap();
    recorder.set_punch_in(100);
    recorder.set_punch_out(160);
    recorder.set_auto_rec(true);
    recorder.set_record(true).unwrap();
    recorder.seek(95);
    recorder.play();

    recorder.advance(5);
    assert!(recorder.recording);

    recorder.advance(60);
    assert!(!recorder.recording);

    recorder.advance(20);
    assert_eq!(recorder.position_wample, 50);
    assert!(!recorder.recording);

    recorder.advance(50);
    assert!(recorder.recording);
}

#[test]
fn punch_out_before_punch_in_is_ignored() {
    let mut recorder = recording_state();
    recorder.set_punch_in(100);
    assert!(!recorder.set_punch_out(99));

    assert_eq!(recorder.punch_out_wample, 48_000);
}

#[test]
fn punch_out_at_punch_in_empties_the_window() {
    let mut recorder = recording_state();
    recorder.set_punch_in(100);

    assert!(recorder.set_punch_out(100));
    assert_eq!(recorder.punch_out_wample, 100);
}

#[test]
fn auto_rec_play_without_record_never_starts_capture() {
    let mut recorder = recording_state();
    recorder.set_punch_in(1);
    recorder.set_punch_out(200);
    recorder.set_auto_rec(true);
    recorder.seek(0);

    recorder.play();

    assert!(!recorder.record_ready);
    assert!(!recorder.recording);

    recorder.advance(1);

    assert!(!recorder.record_ready);
    assert!(!recorder.recording);
}

#[test]
fn auto_rec_with_equal_punch_points_never_starts_capture() {
    let mut recorder = recording_state();
    recorder.punch_in_wample = 0;
    recorder.punch_out_wample = 0;
    recorder.set_auto_rec(true);
    recorder.set_record(true).unwrap();
    recorder.play();

    recorder.advance(10);

    assert!(!recorder.recording);
}

#[test]
fn auto_rec_stops_capture_at_punch_out_while_transport_keeps_rolling() {
    let mut recorder = recording_state();
    recorder.set_punch_in(100);
    recorder.set_punch_out(200);
    recorder.set_auto_rec(true);
    recorder.set_record(true).unwrap();
    recorder.seek(150);
    recorder.play();
    assert!(recorder.recording);

    recorder.advance(50);

    assert!(!recorder.recording);
    assert_eq!(recorder.transport, TransportState::Playing);
    assert_eq!(recorder.position_wample, 200);
}

#[test]
fn auto_rec_does_not_capture_with_an_empty_punch_window() {
    let mut recorder = recording_state();
    recorder.set_punch_in(100);
    recorder.punch_out_wample = 90;
    recorder.set_auto_rec(true);
    recorder.set_record(true).unwrap();
    recorder.seek(110);
    recorder.play();

    recorder.advance(10);

    assert!(!recorder.recording);
}

#[test]
fn stale_punch_points_never_start_capture() {
    let mut recorder = recording_state();
    recorder.set_punch_in(100);
    recorder.set_punch_out(200);
    recorder.seek(90);
    recorder.play();

    recorder.set_record(false).unwrap();
    recorder.advance(150);

    assert!(!recorder.recording);
    assert!(!recorder.record_ready);
}

#[test]
fn manual_punch_overwrites_stored_punch_points() {
    let mut recorder = recording_state();
    recorder.set_punch_in(100);
    recorder.set_punch_out(200);
    recorder.seek(300);
    recorder.play();

    recorder.set_record(true).unwrap();
    recorder.advance(25);
    recorder.set_record(false).unwrap();

    assert_eq!(recorder.punch_in_wample, 300);
    assert_eq!(recorder.punch_out_wample, 325);
}

#[test]
fn punch_gate_toggle_is_independent_of_auto_rec() {
    let mut recorder = recording_state();

    assert!(recorder.toggle_punch_enabled());
    assert!(recorder.punch_enabled);
    assert!(!recorder.auto_rec);

    recorder.set_auto_rec(true);
    assert!(!recorder.toggle_punch_enabled());
    assert!(!recorder.punch_enabled);
    assert!(recorder.auto_rec);
}

#[test]
fn rehearsal_switches_monitoring_without_writing() {
    let mut recorder = recording_state();
    recorder.set_punch_in(100);
    recorder.set_punch_out(200);
    recorder.set_auto_input(true);
    recorder.set_rehearsal(true);
    recorder.seek(90);
    recorder.play();

    recorder.advance(10);
    assert!(recorder.is_track_monitoring_input(0));
    assert!(!recorder.recording);

    recorder.advance(100);
    assert!(!recorder.is_track_monitoring_input(0));
    assert!(!recorder.recording);
}

#[test]
fn rehearsal_does_not_block_record_ready() {
    let mut recorder = recording_state();
    recorder.set_rehearsal(true);

    recorder.set_record(true).unwrap();

    assert!(recorder.record_ready);
    assert_eq!(recorder.transport, TransportState::Stopped);
    assert!(!recorder.recording);
}

#[test]
fn rehearsal_manual_punch_sets_recording_and_punch_points() {
    let mut recorder = recording_state();
    recorder.set_rehearsal(true);
    recorder.play();
    recorder.seek(100);

    recorder.set_record(true).unwrap();
    assert!(recorder.recording);
    assert_eq!(recorder.punch_in_wample, 100);

    recorder.advance(50);
    recorder.set_record(false).unwrap();

    assert!(!recorder.recording);
    assert_eq!(recorder.transport, TransportState::Playing);
    assert_eq!(recorder.punch_out_wample, 150);
}

#[test]
fn rehearsal_record_ready_then_play_starts_recording() {
    let mut recorder = recording_state();
    recorder.set_rehearsal(true);
    recorder.set_record(true).unwrap();

    recorder.play();

    assert_eq!(recorder.transport, TransportState::Playing);
    assert!(recorder.recording);
    assert_eq!(recorder.punch_in_wample, 0);
}

#[test]
fn rehearsal_auto_rec_tracks_punch_window_with_recording_state() {
    let mut recorder = recording_state();
    recorder.set_punch_in(100);
    recorder.set_punch_out(200);
    recorder.set_auto_rec(true);
    recorder.set_rehearsal(true);
    recorder.set_record(true).unwrap();
    recorder.seek(90);
    recorder.play();

    recorder.advance(5);
    assert!(!recorder.recording);

    recorder.advance(10);
    assert!(recorder.recording);

    recorder.advance(100);
    assert!(!recorder.recording);
}

#[test]
fn auto_input_monitors_input_during_active_punch() {
    let mut recorder = recording_state();
    recorder.set_punch_in(100);
    recorder.set_punch_out(200);
    recorder.set_auto_input(true);
    recorder.set_auto_rec(true);
    recorder.set_record(true).unwrap();
    recorder.seek(90);
    recorder.play();

    recorder.advance(5);
    assert!(!recorder.is_track_monitoring_input(0));

    recorder.advance(5);
    assert!(recorder.is_track_monitoring_input(0));

    recorder.advance(100);
    assert!(!recorder.is_track_monitoring_input(0));
}

#[test]
fn routing_presets_map_stereo_sides_to_odd_and_even_tracks() {
    let mut recorder = recording_state();

    assert_eq!(
        recorder.input_source_for_track(0),
        TrackInputSource::StereoLeft
    );
    assert_eq!(
        recorder.input_source_for_track(1),
        TrackInputSource::StereoRight
    );
    assert_eq!(
        recorder.input_source_for_track(2),
        TrackInputSource::StereoLeft
    );
    assert_eq!(
        recorder.input_source_for_track(3),
        TrackInputSource::StereoRight
    );

    recorder.set_routing(InputRoutingPreset::RightOddLeftEven);
    assert_eq!(
        recorder.input_source_for_track(0),
        TrackInputSource::StereoRight
    );
    assert_eq!(
        recorder.input_source_for_track(1),
        TrackInputSource::StereoLeft
    );
}

#[test]
fn mono_and_single_channel_routing_presets_feed_every_track() {
    let mut recorder = recording_state();

    recorder.set_routing(InputRoutingPreset::MixToMono);
    for track in 0..4 {
        assert_eq!(
            recorder.input_source_for_track(track),
            TrackInputSource::StereoMix
        );
    }

    recorder.set_routing(InputRoutingPreset::LeftOnly);
    for track in 0..4 {
        assert_eq!(
            recorder.input_source_for_track(track),
            TrackInputSource::StereoLeft
        );
    }

    recorder.set_routing(InputRoutingPreset::RightOnly);
    for track in 0..4 {
        assert_eq!(
            recorder.input_source_for_track(track),
            TrackInputSource::StereoRight
        );
    }
}

#[test]
fn routing_preset_tokens_and_ui_indices_round_trip() {
    for (index, preset) in InputRoutingPreset::ALL.iter().enumerate() {
        assert_eq!(preset.ui_index(), index as i32);
        assert_eq!(
            InputRoutingPreset::from_ui_index(index as i32),
            Some(*preset)
        );
        assert_eq!(InputRoutingPreset::parse(preset.as_str()), Some(*preset));
    }

    assert_eq!(InputRoutingPreset::from_ui_index(-1), None);
    assert_eq!(InputRoutingPreset::from_ui_index(5), None);
    assert_eq!(InputRoutingPreset::parse("sideways"), None);
}

#[test]
fn per_track_input_assignment_overrides_routing_preset() {
    let mut recorder = recording_state();

    recorder
        .set_track_input(0, TrackInputSource::JackPort(7))
        .unwrap();

    assert_eq!(
        recorder.input_source_for_track(0),
        TrackInputSource::JackPort(7)
    );
    assert_eq!(
        recorder.input_source_for_track(1),
        TrackInputSource::StereoRight
    );
    assert_eq!(
        recorder.set_track_input(4, TrackInputSource::StereoLeft),
        Err(RecorderError::InvalidTrack(4))
    );
}

#[test]
fn jack_rate_mismatch_is_reported_without_restamping_song_rate() {
    let mut recorder = recording_state();
    recorder.set_record(true).unwrap();
    recorder.play();

    recorder.set_jack_rate(Some(44_100));

    assert!(recorder.rate_mismatch());
    assert_eq!(recorder.capture_rate(), 44_100);
    assert_eq!(recorder.sample_rate, 48_000);

    recorder.stop();
    assert_eq!(recorder.sample_rate, 48_000);
}

#[test]
fn capture_controls_copy_preserves_playback_position() {
    let mut target = RecorderState::new(2, 48_000);
    target.set_song_length(96_000);
    target.seek(1_000);
    target.play();
    let mut source = RecorderState::new(2, 48_000);
    source.set_song_length(96_000);
    source.set_drive_bytes_per_second(required_capture_bytes_per_second(96_000, 24));
    source.set_auto_rec(true);
    source.set_record(true).unwrap();
    source.set_punch_in(10);
    source.set_punch_out(20);
    source.set_jack_rate(Some(44_100));
    source.set_write_protected(true);
    source.set_arm(0, true).unwrap();
    source.seek(9_000);

    target.copy_capture_controls_from(&source);

    assert_eq!(target.position_wample, 1_000);
    assert_eq!(target.song_wamples, 96_000);
    assert!(target.auto_rec);
    assert!(target.record_ready);
    assert_eq!(target.jack_rate, Some(44_100));
    assert!(target.write_protected);
    assert!(target.armed[0]);
    assert!(!target.recording);

    target.set_write_protected(false);
    target.seek(15);

    assert!(target.recording);
}

#[test]
fn capture_controls_copy_does_not_shrink_track_vectors() {
    let mut target = RecorderState::new(6, 48_000);
    let source = RecorderState::new(2, 48_000);

    target.copy_capture_controls_from(&source);

    assert_eq!(target.armed.len(), 6);
    assert_eq!(target.track_inputs.len(), 6);
}

#[test]
fn track_selection_toggles_and_validates_track() {
    let mut recorder = RecorderState::new(4, 48_000);

    assert!(recorder.track_selected.iter().all(|selected| !selected));
    assert_eq!(recorder.toggle_track_selected(1), Ok(true));
    assert!(recorder.is_track_selected(1));
    assert_eq!(recorder.toggle_track_selected(1), Ok(false));
    assert!(!recorder.is_track_selected(1));
    assert_eq!(
        recorder.toggle_track_selected(4),
        Err(RecorderError::InvalidTrack(4))
    );
    assert!(!recorder.is_track_selected(4));
}

#[test]
fn track_selection_is_locked_during_playback_and_recording() {
    let mut recorder = RecorderState::new(2, 48_000);

    recorder.transport = TransportState::Playing;
    assert_eq!(
        recorder.toggle_track_selected(0),
        Err(RecorderError::TrackSelectionUnavailable)
    );
    assert!(!recorder.is_track_selected(0));

    recorder.transport = TransportState::Stopped;
    recorder.recording = true;
    assert_eq!(
        recorder.toggle_track_selected(0),
        Err(RecorderError::TrackSelectionUnavailable)
    );
    assert!(!recorder.is_track_selected(0));

    recorder.recording = false;
    assert_eq!(recorder.toggle_track_selected(0), Ok(true));
}

#[test]
fn track_selection_is_cleared_by_channel_change_and_explicit_clear() {
    let mut recorder = RecorderState::new(4, 48_000);

    recorder.toggle_track_selected(0).unwrap();
    recorder.toggle_track_selected(2).unwrap();
    recorder.clear_track_selection();
    assert!(recorder.track_selected.iter().all(|selected| !selected));

    recorder.toggle_track_selected(0).unwrap();
    recorder.toggle_track_selected(2).unwrap();
    recorder.set_logical_channels(2);
    assert!(recorder.track_selected.iter().all(|selected| !selected));
}

#[test]
fn capture_controls_copy_preserves_track_selection() {
    let mut target = RecorderState::new(6, 48_000);
    let mut source = RecorderState::new(4, 48_000);

    target.toggle_track_selected(5).unwrap();
    source.toggle_track_selected(1).unwrap();

    target.copy_capture_controls_from(&source);

    assert_eq!(target.track_selected.len(), 6);
    assert!(target.is_track_selected(1));
    assert!(!target.is_track_selected(5));
}

#[test]
fn restore_user_state_preserves_track_selection() {
    let mut previous = RecorderState::new(4, 48_000);
    let mut fresh = RecorderState::new(4, 48_000);

    previous.toggle_track_selected(0).unwrap();
    previous.toggle_track_selected(2).unwrap();
    fresh.toggle_track_selected(3).unwrap();

    fresh.restore_user_state(&previous);

    assert!(fresh.is_track_selected(0));
    assert!(!fresh.is_track_selected(1));
    assert!(fresh.is_track_selected(2));
    assert!(!fresh.is_track_selected(3));
}

#[test]
fn set_song_length_clears_loop_auto_flags_when_loop_invalid() {
    let mut recorder = RecorderState::new(2, 48_000);
    recorder.set_loop(100, 200, true).unwrap();

    recorder.set_song_length(50);

    assert!(!recorder.loop_enabled);
    assert!(!recorder.auto_play);
    assert!(!recorder.auto_return);
}

#[test]
fn copy_capture_controls_from_clears_auto_flags_for_invalid_loop() {
    let mut source = RecorderState::new(2, 48_000);
    source.set_loop(100, 200, true).unwrap();
    let mut target = RecorderState::new(2, 48_000);
    target.set_song_length(100);

    target.copy_capture_controls_from(&source);

    assert!(!target.loop_enabled);
    assert!(!target.auto_play);
    assert!(!target.auto_return);
}

#[test]
fn restore_user_state_clears_auto_flags_for_invalid_loop() {
    let mut previous = RecorderState::new(2, 48_000);
    previous.set_loop(100, 200, true).unwrap();
    let mut fresh = RecorderState::new(2, 48_000);
    fresh.set_song_length(100);

    fresh.restore_user_state(&previous);

    assert!(!fresh.loop_enabled);
    assert!(!fresh.auto_play);
    assert!(!fresh.auto_return);
}

#[test]
fn setting_auto_rec_off_preserves_manual_recording() {
    let mut recorder = recording_state();
    recorder.set_record(true).unwrap();
    recorder.play();
    assert!(recorder.recording);

    recorder.set_auto_rec(false);

    assert!(recorder.recording);
    assert!(recorder.record_ready);
}

#[test]
fn disarming_tracks_stops_active_capture() {
    let mut recorder = recording_state();
    recorder.set_record(true).unwrap();
    recorder.play();
    assert!(recorder.recording);

    recorder.set_all_armed(false);

    assert!(!recorder.recording);
}

#[test]
fn write_protection_stops_active_capture() {
    let mut recorder = recording_state();
    recorder.set_record(true).unwrap();
    recorder.play();
    assert!(recorder.recording);

    recorder.set_write_protected(true);

    assert!(!recorder.recording);
}

#[test]
fn moving_punch_out_stops_active_auto_rec() {
    let mut recorder = recording_state();
    recorder.set_auto_rec(true);
    recorder.set_punch_in(100);
    assert!(recorder.set_punch_out(200));
    recorder.set_record(true).unwrap();
    recorder.play();
    recorder.seek(150);
    assert!(recorder.recording);

    assert!(recorder.set_punch_out(120));

    assert!(!recorder.recording);
}

#[test]
fn disabling_punch_stops_active_auto_rec() {
    let mut recorder = recording_state();
    recorder.set_auto_rec(true);
    recorder.set_punch_enabled(true);
    recorder.set_punch_in(100);
    assert!(recorder.set_punch_out(200));
    recorder.set_record(true).unwrap();
    recorder.play();
    recorder.seek(150);
    assert!(recorder.recording);

    recorder.set_punch_enabled(false);

    assert!(!recorder.recording);
}
