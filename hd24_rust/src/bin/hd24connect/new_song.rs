//! FLUID-based New Song dialog, mirroring `src/frontend/dialog_newsong.fl`.

use super::fluid_setup::set_id;
use super::*;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static NEW_SONG_OK: AtomicBool = AtomicBool::new(false);
static NEW_SONG_MODE: AtomicU32 = AtomicU32::new(2);

/// Parameters returned by the New Song dialog.
pub struct NewSongResult {
    pub name: String,
    pub sample_rate: u32,
    pub tracks: u32,
    pub wamples: u32,
}

/// Remove characters that C++ rejects in song names.
pub fn filter_name(input: &str) -> String {
    const INVALID: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
    input
        .chars()
        .take(64)
        .filter(|character| !INVALID.contains(character))
        .collect()
}

/// Parse the leading decimal number from labels such as `44100 Hz`.
pub fn parse_leading_u32(input: &str) -> Option<u32> {
    input
        .trim_start()
        .split(|character: char| !character.is_ascii_digit())
        .next()
        .filter(|value| !value.is_empty())?
        .parse()
        .ok()
}

/// Effective sample rate used by HD24 wample arithmetic.
pub fn effective_rate(sample_rate: u32) -> u32 {
    if sample_rate >= 88_200 {
        sample_rate / 2
    } else {
        sample_rate
    }
}

/// Highest track-choice index allowed for a sample rate.
pub fn max_track_index(sample_rate: u32) -> usize {
    if sample_rate >= 88_200 { 7 } else { 10 }
}

/// Convert dialog length fields into wamples, as in C++ `getsonglen()`.
pub fn length_wamples(
    hours: u32,
    minutes: u32,
    seconds: u32,
    subseconds: u32,
    sample_rate: u32,
    _tracks: u32,
    mode: u32,
) -> u32 {
    let channel_multiple: u32 = if sample_rate >= 88_200 { 2 } else { 1 };
    let real_rate = effective_rate(sample_rate).max(1);
    let frames_per_second = match mode {
        0 => 100,
        1 => real_rate,
        _ => 30,
    }
    .max(1);
    let whole_seconds = u64::from(hours) * 3600 + u64::from(minutes) * 60 + u64::from(seconds);
    let Some(base) = whole_seconds
        .checked_mul(u64::from(real_rate))
        .and_then(|value| {
            value.checked_add(
                u64::from(subseconds) * u64::from(sample_rate.max(1))
                    / (u64::from(frames_per_second) * u64::from(channel_multiple)),
            )
        })
    else {
        return u32::MAX;
    };
    u32::try_from(base).unwrap_or(u32::MAX)
}

pub(crate) fn mode_label(mode: u32, sample_rate: u32) -> &'static str {
    match mode {
        0 => "Sec/100",
        1 if sample_rate >= 88_200 => "2*Sams",
        1 => "Samples",
        _ => "Frames",
    }
}

fn hide_dialog() {
    if let Some(mut window) = app::widget_from_id::<window::Window>("new_song_window") {
        window.hide();
    }
}

fn choice_value(id: &str) -> i32 {
    app::widget_from_id::<menu::Choice>(id)
        .map(|choice| choice.value())
        .unwrap_or(0)
}

fn choice_text(id: &str) -> Option<String> {
    app::widget_from_id::<menu::Choice>(id).and_then(|choice| choice.text(choice.value()))
}

fn int_input_value(id: &str) -> u32 {
    app::widget_from_id::<input::IntInput>(id)
        .and_then(|field| parse_leading_u32(&field.value()))
        .unwrap_or(0)
}

fn set_choice_value(id: &str, value: i32) {
    if let Some(mut choice) = app::widget_from_id::<menu::Choice>(id) {
        choice.set_value(value);
    }
}

fn refresh_mode_label() {
    let mode = NEW_SONG_MODE.load(Ordering::SeqCst);
    let sample_rate =
        parse_leading_u32(&choice_text("new_song_rate").unwrap_or_default()).unwrap_or(44_100);
    if let Some(mut button) = app::widget_from_id::<button::Button>("new_song_mode") {
        button.set_label(mode_label(mode, sample_rate));
    }
}

fn enforce_track_limit() {
    let sample_rate =
        parse_leading_u32(&choice_text("new_song_rate").unwrap_or_default()).unwrap_or(44_100);
    let maximum = max_track_index(sample_rate) as i32;
    if choice_value("new_song_tracks") > maximum {
        set_choice_value("new_song_tracks", maximum);
    }
}

pub fn setup(layout: &mut fluid_ui::dialog_newsong) {
    set_id(&mut layout.newwindow, "new_song_window");
    set_id(&mut layout.button_ok, "new_song_ok");
    set_id(&mut layout.button_cancel, "new_song_cancel");
    set_id(&mut layout.hr, "new_song_hours");
    set_id(&mut layout.min, "new_song_minutes");
    set_id(&mut layout.sec, "new_song_seconds");
    set_id(&mut layout.subsec, "new_song_subseconds");
    set_id(&mut layout.button_mode, "new_song_mode");
    set_id(&mut layout.currname, "new_song_name");
    set_id(&mut layout.ratechoice, "new_song_rate");
    set_id(&mut layout.numtracks, "new_song_tracks");

    layout.currname.set_maximum_size(64);
    layout.currname.set_value("Song Name");
    layout.hr.set_value("0");
    layout.min.set_value("0");
    layout.sec.set_value("0");
    layout.subsec.set_value("0");
    layout.ratechoice.set_value(0);
    layout.numtracks.set_value(10);
    NEW_SONG_MODE.store(2, Ordering::SeqCst);
    layout.button_mode.set_label("Frames");

    layout.currname.set_callback(|_| {
        if let Some(mut field) = app::widget_from_id::<input::Input>("new_song_name") {
            let filtered = filter_name(&field.value());
            if filtered != field.value() {
                field.set_value(&filtered);
            }
        }
    });
    layout.ratechoice.set_callback(|_| {
        enforce_track_limit();
        refresh_mode_label();
    });
    layout.numtracks.set_callback(|_| enforce_track_limit());
    layout.button_mode.set_callback(|_| {
        let mode = (NEW_SONG_MODE.load(Ordering::SeqCst) + 1) % 3;
        NEW_SONG_MODE.store(mode, Ordering::SeqCst);
        refresh_mode_label();
    });
    layout.button_ok.set_callback(|_| {
        if let Some(mut field) = app::widget_from_id::<input::Input>("new_song_name") {
            let filtered = filter_name(&field.value());
            field.set_value(&filtered);
        }
        NEW_SONG_OK.store(true, Ordering::SeqCst);
        hide_dialog();
    });
    layout.button_cancel.set_callback(|_| {
        NEW_SONG_OK.store(false, Ordering::SeqCst);
        hide_dialog();
    });
}

/// Show the modal New Song dialog and return the entered parameters.
pub fn show() -> Option<NewSongResult> {
    NEW_SONG_OK.store(false, Ordering::SeqCst);
    group::Group::set_current(None::<&group::Group>);
    let mut layout = fluid_ui::dialog_newsong::make_window();
    group::Group::set_current(None::<&group::Group>);
    setup(&mut layout);
    layout.newwindow.show();
    while layout.newwindow.shown() {
        app::wait();
    }
    if !NEW_SONG_OK.load(Ordering::SeqCst) {
        return None;
    }
    let name = app::widget_from_id::<input::Input>("new_song_name")
        .map(|field| filter_name(&field.value()))?;
    if name.trim().is_empty() {
        return None;
    }
    let sample_rate =
        parse_leading_u32(&choice_text("new_song_rate").unwrap_or_default()).unwrap_or(44_100);
    let tracks =
        parse_leading_u32(&choice_text("new_song_tracks").unwrap_or_default()).unwrap_or(24);
    let wamples = length_wamples(
        int_input_value("new_song_hours"),
        int_input_value("new_song_minutes"),
        int_input_value("new_song_seconds"),
        int_input_value("new_song_subseconds"),
        sample_rate,
        tracks,
        NEW_SONG_MODE.load(Ordering::SeqCst),
    );
    Some(NewSongResult {
        name,
        sample_rate,
        tracks,
        wamples,
    })
}
