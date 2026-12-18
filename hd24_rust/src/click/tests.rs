use super::*;

#[test]
fn validate_params_defaults_ok() {
    validate_params(&ClickParams::default()).unwrap();
}

#[test]
fn validate_params_rejects_bad_values() {
    let mut p = ClickParams {
        start_bpm: 0.0,
        ..Default::default()
    };
    assert!(matches!(
        validate_params(&p),
        Err(ClickError::InvalidParams(_))
    ));
    p.start_bpm = 120.0;
    p.beats_per_bar = 0;
    assert!(matches!(
        validate_params(&p),
        Err(ClickError::InvalidParams(_))
    ));
    p.beats_per_bar = 4;
    p.beat_unit = 3;
    assert!(matches!(
        validate_params(&p),
        Err(ClickError::InvalidParams(_))
    ));
    p.beat_unit = 4;
    p.subdivision = 0;
    assert!(matches!(
        validate_params(&p),
        Err(ClickError::InvalidParams(_))
    ));
}

#[test]
fn beat_interval_slopes() {
    let sr = 48000;
    let range = 48000 * 10;
    let a = beat_interval_wamples(sr, 120.0, 120.0, range, 0, 1);
    let b = beat_interval_wamples(sr, 120.0, 120.0, range, range - 1, 1);
    assert_eq!(a, 24000);
    assert_eq!(b, 24000);
    let start = beat_interval_wamples(sr, 60.0, 120.0, range, 0, 1);
    let end = beat_interval_wamples(sr, 60.0, 120.0, range, range - 1, 1);
    assert!(start > end);
}

#[test]
fn render_clicks_places_accent_and_beats() {
    let p = ClickParams {
        start_bpm: 120.0,
        end_bpm: 120.0,
        beats_per_bar: 4,
        beat_unit: 4,
        subdivision: 1,
    };
    let out = render_clicks(48000, 48000, &p).unwrap();
    // first click should be non-zero (accent)
    assert!(out.iter().take(20).any(|v| *v != 0));
    // at 0.5s (24000 samples) second beat
    assert!(out[24000..24010].iter().any(|v| *v != 0));
    // a quiet spot between clicks
    assert_eq!(out[5000], 0);
}

#[test]
fn render_clicks_subdivision_adds_hits() {
    let p = ClickParams {
        start_bpm: 120.0,
        end_bpm: 120.0,
        beats_per_bar: 4,
        beat_unit: 4,
        subdivision: 2,
    };
    let out = render_clicks(48000, 48000, &p).unwrap();
    // eighth note at half beat = 12000 samples
    assert!(out[12000..12010].iter().any(|v| *v != 0));
}
