use super::*;

#[test]
fn default_state_matches_cpp_mixer_defaults() {
    let mixer = MixerState::new(MIXER_CHANNELS, 48_000);

    assert_eq!(mixer.channels.len(), 24);
    assert!(mixer.bypass);
    assert!(!mixer.mono);
    assert!(mixer.eq_enabled);
    assert_eq!(mixer.master_fader, 90.0);
    for channel in &mixer.channels {
        assert!(!channel.bypass);
        assert_eq!(channel.fader, 90.0);
        assert_eq!(channel.pan, 0.0);
        assert!(!channel.mute);
        assert!(!channel.solo);
        assert_eq!(channel.eq.len(), EQ_BANDS);
    }
}

#[test]
fn toggling_bypass_keeps_level_with_neutral_settings() {
    let mut mixer = MixerState::new(1, 48_000);
    let bypassed = mixer.mix_frame(&[1.0]);

    mixer.set_bypass(false).unwrap();
    let active = mixer.mix_frame(&[1.0]);

    assert_eq!(bypassed, (0.5, 0.5));
    assert_eq!(active, (0.5, 0.5));
}

#[test]
fn clearing_global_bypass_restores_channel_fader_control() {
    let mut mixer = MixerState::new(1, 48_000);
    mixer.set_bypass(false).unwrap();

    assert!(mixer.channels.iter().all(|channel| !channel.bypass));

    mixer.set_pan(0, 1.0).unwrap();
    mixer.set_fader(0, 90.0).unwrap();
    let (_, unity) = mixer.mix_frame(&[1.0]);
    mixer.set_fader(0, 30.0).unwrap();
    let (_, reduced) = mixer.mix_frame(&[1.0]);

    assert!((unity - 1.0).abs() < 0.0001);
    assert!((reduced - 0.1).abs() < 0.001);
}

#[test]
fn clearing_global_bypass_makes_pan_and_eq_effective_without_channel_edits() {
    let mut mixer = MixerState::new(1, 48_000);
    mixer.set_bypass(false).unwrap();
    mixer.set_pan(0, 1.0).unwrap();
    mixer
        .set_eq(
            0,
            0,
            EqBand {
                enabled: true,
                frequency: 100.0,
                gain_db: 0.0,
                q: 1.0,
            },
        )
        .unwrap();

    assert!(mixer.channels.iter().all(|channel| !channel.bypass));

    let peak_right = |mixer: &mut MixerState| {
        let mut peak = 0.0f32;
        for index in 0..4_800 {
            let phase = index as f32 / 48_000.0 * 2.0 * std::f32::consts::PI * 100.0;
            let (_, right) = mixer.mix_frame(&[phase.sin() * 0.1]);
            peak = peak.max(right.abs());
        }
        peak
    };
    let plain = peak_right(&mut mixer);
    mixer
        .set_eq(
            0,
            0,
            EqBand {
                enabled: true,
                frequency: 100.0,
                gain_db: 12.0,
                q: 1.0,
            },
        )
        .unwrap();
    let boosted = peak_right(&mut mixer);
    let (left, _) = mixer.mix_frame(&[0.1]);

    assert_eq!(left, 0.0);
    assert!(
        boosted > plain * 1.5,
        "EQ boost should raise peak: {boosted} vs {plain}"
    );
}

#[test]
fn fader_conversion_matches_cpp_curve() {
    assert_eq!(fader_to_gain(0.0), 0.0);
    assert!((fader_to_gain(90.0) - 1.0).abs() < f32::EPSILON);
    assert!((gain_to_fader(1.0) - 90.0).abs() < f32::EPSILON);
    assert_eq!(gain_to_fader(0.0), 0.0);
}

#[test]
fn channel_fader_scales_signal_when_not_bypassed() {
    let mut mixer = MixerState::new(1, 48_000);
    mixer.set_bypass(false).unwrap();
    mixer.set_channel_bypass(0, false).unwrap();
    mixer.set_pan(0, 1.0).unwrap();

    mixer.set_fader(0, 90.0).unwrap();
    let (_, right_unity) = mixer.mix_frame(&[1.0]);
    mixer.set_fader(0, 30.0).unwrap();
    let (_, right_quiet) = mixer.mix_frame(&[1.0]);
    mixer.set_fader(0, 0.0).unwrap();
    let (_, right_silent) = mixer.mix_frame(&[1.0]);

    assert!((right_unity - 1.0).abs() < 0.0001);
    assert!((right_quiet - 0.1).abs() < 0.001);
    assert_eq!(right_silent, 0.0);
}

#[test]
fn channel_fader_has_no_effect_when_bypassed() {
    let mut mixer = MixerState::new(1, 48_000);
    mixer.set_bypass(false).unwrap();
    mixer.set_channel_bypass(0, true).unwrap();
    mixer.set_fader(0, 0.0).unwrap();
    let out1 = mixer.mix_frame(&[1.0]);
    mixer.set_fader(0, 127.0).unwrap();
    let out2 = mixer.mix_frame(&[1.0]);
    assert_eq!(out1, out2);
}

#[test]
fn channel_peak_follows_post_fader_pre_pan_signal() {
    let mut mixer = MixerState::new(1, 48_000);
    mixer.set_bypass(false).unwrap();
    mixer.set_fader(0, 30.0).unwrap();
    mixer.set_pan(0, -1.0).unwrap();

    let (left, _) = mixer.mix_frame(&[1.0]);

    assert!((left - 0.1).abs() < 0.001);
    assert!((mixer.channel_peak(0) - 0.1).abs() < 0.001);
}

#[test]
fn global_bypass_leaves_channel_peak_zero_but_updates_master_peaks() {
    let mut mixer = MixerState::new(1, 48_000);

    let (left, right) = mixer.mix_frame(&[1.0]);

    assert_eq!((left, right), (0.5, 0.5));
    assert_eq!(mixer.channel_peak(0), 0.0);
    assert!((mixer.master_peak_left() - 0.5).abs() < 0.0001);
    assert!((mixer.master_peak_right() - 0.5).abs() < 0.0001);
}

#[test]
fn global_bypass_mirrors_each_track_to_both_outputs() {
    let mut mixer = MixerState::new(2, 48_000);
    mixer.set_bypass(false).unwrap();
    mixer.set_channel_bypass(0, true).unwrap();
    mixer.set_channel_bypass(1, false).unwrap();
    mixer.set_fader(1, 90.0).unwrap();

    assert_eq!(mixer.mix_frame(&[1.0, 0.5]), (0.75, 0.75));

    mixer.set_bypass(true).unwrap();
    assert_eq!(mixer.mix_frame(&[1.0, 0.5]), (0.75, 0.75));
}

#[test]
fn pan_places_signal_between_outputs() {
    let mut mixer = MixerState::new(2, 48_000);
    mixer.set_bypass(false).unwrap();
    mixer.set_channel_bypass(0, false).unwrap();
    mixer.set_mute(1, true).unwrap();
    mixer.set_pan(0, 1.0).unwrap();

    assert_eq!(mixer.mix_frame(&[1.0, 1.0]), (0.0, 1.0));

    mixer.set_pan(0, -1.0).unwrap();
    assert_eq!(mixer.mix_frame(&[1.0, 1.0]), (1.0, 0.0));
}

#[test]
fn mute_and_solo_match_cpp_trackon_rule() {
    let mut mixer = MixerState::new(2, 48_000);
    mixer.set_bypass(false).unwrap();
    mixer.set_channel_bypass(0, false).unwrap();
    mixer.set_channel_bypass(1, false).unwrap();

    mixer.set_mute(0, true).unwrap();
    assert_eq!(mixer.mix_frame(&[1.0, 1.0]), (0.5, 0.5));

    mixer.set_mute(0, false).unwrap();
    mixer.set_solo(1, true).unwrap();
    assert_eq!(mixer.mix_frame(&[1.0, 1.0]), (0.5, 0.5));

    mixer.set_mute(1, true).unwrap();
    assert_eq!(mixer.mix_frame(&[1.0, 1.0]), (0.0, 0.0));
}

#[test]
fn master_fader_and_clipping_are_applied_last() {
    let mut mixer = MixerState::new(1, 48_000);
    mixer.set_bypass(false).unwrap();
    mixer.set_channel_bypass(0, false).unwrap();
    mixer.set_pan(0, 1.0).unwrap();
    mixer.set_master_fader(96.0).unwrap();

    let (left, right) = mixer.mix_frame(&[1.0]);
    assert_eq!(left, 0.0);
    assert_eq!(right, 1.0);
}

#[test]
fn eq_peaking_boosts_signal_when_enabled() {
    let mut mixer = MixerState::new(1, 48_000);
    mixer.set_bypass(false).unwrap();
    mixer.set_channel_bypass(0, false).unwrap();
    mixer
        .set_eq(
            0,
            0,
            EqBand {
                enabled: true,
                frequency: 1_000.0,
                gain_db: 12.0,
                q: 1.0,
            },
        )
        .unwrap();

    let mut max_amp = 0.0f32;
    for i in 0..4800 {
        let sample = ((i as f32 / 48_000.0) * 2.0 * std::f32::consts::PI * 1_000.0).sin() * 0.1;
        let (_, right) = mixer.mix_frame(&[sample]);
        max_amp = max_amp.max(right.abs());
    }
    assert!(
        max_amp > 0.15,
        "EQ boost should increase amplitude, got {max_amp}"
    );
}

#[test]
fn eq_disabled_does_not_change_signal() {
    let mut with_eq = MixerState::new(1, 48_000);
    with_eq.set_bypass(false).unwrap();
    with_eq.set_channel_bypass(0, false).unwrap();
    with_eq
        .set_eq(
            0,
            0,
            EqBand {
                enabled: true,
                frequency: 1_000.0,
                gain_db: 12.0,
                q: 1.0,
            },
        )
        .unwrap();
    with_eq.set_eq_enabled(false).unwrap();

    let mut plain = MixerState::new(1, 48_000);
    plain.set_bypass(false).unwrap();
    plain.set_channel_bypass(0, false).unwrap();

    for i in 0..256 {
        let sample = (i as f32 * 0.1).sin() * 0.2;
        assert_eq!(with_eq.mix_frame(&[sample]), plain.mix_frame(&[sample]));
    }
}

#[test]
fn mix_frame_reports_channel_and_master_peaks() {
    let mut mixer = MixerState::new(2, 48_000);
    mixer.set_bypass(false).unwrap();
    mixer.set_channel_bypass(0, false).unwrap();
    mixer.set_channel_bypass(1, false).unwrap();
    mixer.set_pan(0, -1.0).unwrap();
    mixer.set_pan(1, 1.0).unwrap();

    let _ = mixer.mix_frame(&[0.5, 0.25]);
    assert!((mixer.channel_peak(0) - 0.5).abs() < 0.0001);
    assert!((mixer.channel_peak(1) - 0.25).abs() < 0.0001);
    assert!((mixer.master_peak_left() - 0.5).abs() < 0.0001);
    assert!((mixer.master_peak_right() - 0.25).abs() < 0.0001);

    mixer.clear_peaks();
    assert_eq!(mixer.channel_peak(0), 0.0);
    assert_eq!(mixer.master_peak_left(), 0.0);
}

#[test]
fn setters_reject_invalid_channels_and_values() {
    let mut mixer = MixerState::new(1, 48_000);
    assert_eq!(
        mixer.set_fader(1, 90.0),
        Err(MixError::ChannelOutOfRange(1))
    );
    assert_eq!(
        mixer.set_pan(0, f32::NAN),
        Err(MixError::InvalidNumber("pan".to_owned()))
    );
}

#[test]
fn mix_file_round_trip_preserves_settings() {
    let mut mixer = MixerState::new(MIXER_CHANNELS, 96_000);
    mixer.set_fader(2, 84.0).unwrap();
    mixer.set_pan(2, -0.5).unwrap();
    mixer.set_mute(2, true).unwrap();
    mixer.set_solo(3, true).unwrap();
    mixer.set_channel_bypass(4, false).unwrap();
    mixer
        .set_eq(
            2,
            0,
            EqBand {
                enabled: true,
                frequency: 120.0,
                gain_db: 3.5,
                q: 0.7,
            },
        )
        .unwrap();
    mixer.set_eq_enabled(false).unwrap();
    mixer.set_mono(true).unwrap();
    mixer.set_master_fader(93.0).unwrap();
    mixer.set_bypass(false).unwrap();

    let text = mixer.to_mix_text();
    let loaded = MixerState::from_mix_text(&text).unwrap();

    assert_eq!(loaded.fader(2), 84.0);
    assert_eq!(loaded.pan(2), -0.5);
    assert!(loaded.channels[2].mute);
    assert!(loaded.channels[3].solo);
    assert_eq!(loaded.channels[2].eq[0].frequency, 120.0);
    assert_eq!(loaded.channels[2].eq[0].gain_db, 3.5);
    assert!(!loaded.eq_enabled);
    assert!(loaded.mono);
    assert_eq!(loaded.master_fader, 93.0);
}

#[test]
fn mix_file_parser_ignores_unknown_settings_and_tracks() {
    let text = "[Track=99]\nmute=1\n[Track=1]\nfader=90\nunknown=yes\n[Master]\nfader=90\n";
    let mixer = MixerState::from_mix_text(text).unwrap();

    assert_eq!(mixer.channels.len(), 24);
    assert!(!mixer.channels[0].mute);
}

#[test]
fn mix_file_parser_reports_bad_numbers() {
    let text = "[Track=1]\nfader=not-a-number\n";
    assert!(matches!(
        MixerState::from_mix_text(text),
        Err(MixError::InvalidNumber(_))
    ));
}
