use super::fluid_setup::set_id;
use super::*;
use hd24_rust::{track_slip_limit, track_slip_rate};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

static EDIT_OK: AtomicBool = AtomicBool::new(false);
static EDIT_UNIT: AtomicU32 = AtomicU32::new(0);
static EDIT_SAMPLES: AtomicI32 = AtomicI32::new(0);
static EDIT_RATE: AtomicU32 = AtomicU32::new(48_000);

/// Input unit used by the track-slip edit dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlipUnit {
    Samples,
    Msec,
}

impl SlipUnit {
    fn from_code(code: u32) -> Self {
        if code == 1 { Self::Msec } else { Self::Samples }
    }

    fn code(self) -> u32 {
        match self {
            Self::Samples => 0,
            Self::Msec => 1,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Samples => "Samples",
            Self::Msec => "msec",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Samples => Self::Msec,
            Self::Msec => Self::Samples,
        }
    }
}

/// Effective playback rate used to interpret track-slip samples.
pub fn effective_rate(sample_rate: u32) -> u32 {
    track_slip_rate(sample_rate)
}

/// Format one dropdown entry for a logical one-based track.
pub fn label(track: usize, samples: i32, sample_rate: u32) -> String {
    let rate = effective_rate(sample_rate);
    let msec = if rate == 0 {
        0.0
    } else {
        f64::from(samples) * 1000.0 / f64::from(rate)
    };
    let sign = if samples < 0 { '-' } else { '+' };
    format!(
        "Track {track:02} {sign}{:.1} msec ({samples} samples)",
        msec.abs()
    )
}

/// Parse a finite signed decimal number from dialog input.
pub fn parse_signed_number(input: &str) -> Option<f64> {
    input
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

/// Convert a dialog value to clamped signed samples.
pub fn samples_from_value(value: f64, unit: SlipUnit, sample_rate: u32) -> i32 {
    let rate = effective_rate(sample_rate);
    let samples = match unit {
        SlipUnit::Samples => value,
        SlipUnit::Msec => value * f64::from(rate) / 1000.0,
    };
    let limit = f64::from(track_slip_limit(sample_rate));
    samples.round().clamp(-limit, limit) as i32
}

/// Format stored samples in the currently selected dialog unit.
pub fn value_from_samples(samples: i32, unit: SlipUnit, sample_rate: u32) -> String {
    match unit {
        SlipUnit::Samples => samples.to_string(),
        SlipUnit::Msec => {
            let rate = effective_rate(sample_rate);
            if rate == 0 {
                "0.0".to_owned()
            } else {
                format!("{:.1}", f64::from(samples) * 1000.0 / f64::from(rate))
            }
        }
    }
}

fn hide_dialog() {
    if let Some(mut window) = app::widget_from_id::<window::Window>("track_slip_edit_window") {
        window.hide();
    }
}

fn refresh_value() {
    let unit = SlipUnit::from_code(EDIT_UNIT.load(Ordering::SeqCst));
    let text = value_from_samples(
        EDIT_SAMPLES.load(Ordering::SeqCst),
        unit,
        EDIT_RATE.load(Ordering::SeqCst),
    );
    if let Some(mut field) = app::widget_from_id::<input::Input>("track_slip_edit_value") {
        field.set_value(&text);
    }
}

fn refresh_mode_button() {
    let unit = SlipUnit::from_code(EDIT_UNIT.load(Ordering::SeqCst));
    if let Some(mut button) = app::widget_from_id::<button::Button>("track_slip_edit_unit") {
        button.set_label(unit.label());
    }
}

pub fn setup(
    layout: &mut fluid_ui::dialog_trackslip,
    track: usize,
    samples: i32,
    sample_rate: u32,
) {
    set_id(&mut layout.editwindow, "track_slip_edit_window");
    set_id(&mut layout.track_label, "track_slip_edit_track");
    set_id(&mut layout.value, "track_slip_edit_value");
    set_id(&mut layout.button_mode, "track_slip_edit_unit");
    set_id(&mut layout.button_ok, "track_slip_edit_ok");
    set_id(&mut layout.button_cancel, "track_slip_edit_cancel");

    EDIT_OK.store(false, Ordering::SeqCst);
    EDIT_UNIT.store(SlipUnit::Samples.code(), Ordering::SeqCst);
    EDIT_SAMPLES.store(
        samples.clamp(
            -track_slip_limit(sample_rate),
            track_slip_limit(sample_rate),
        ),
        Ordering::SeqCst,
    );
    EDIT_RATE.store(sample_rate, Ordering::SeqCst);
    layout.track_label.set_label(&format!("Track {track:02}"));
    refresh_value();
    refresh_mode_button();

    layout.button_mode.set_callback(|_| {
        let unit = SlipUnit::from_code(EDIT_UNIT.load(Ordering::SeqCst)).next();
        EDIT_UNIT.store(unit.code(), Ordering::SeqCst);
        refresh_mode_button();
        refresh_value();
    });
    layout.button_ok.set_callback(|_| {
        let unit = SlipUnit::from_code(EDIT_UNIT.load(Ordering::SeqCst));
        let value = app::widget_from_id::<input::Input>("track_slip_edit_value")
            .and_then(|field| parse_signed_number(&field.value()))
            .unwrap_or(0.0);
        let samples = samples_from_value(value, unit, EDIT_RATE.load(Ordering::SeqCst));
        EDIT_SAMPLES.store(samples, Ordering::SeqCst);
        EDIT_OK.store(true, Ordering::SeqCst);
        hide_dialog();
    });
    layout.button_cancel.set_callback(|_| {
        EDIT_OK.store(false, Ordering::SeqCst);
        hide_dialog();
    });
}

/// Run the modal edit dialog and return the accepted signed sample offset.
pub fn show(track: usize, samples: i32, sample_rate: u32) -> Option<i32> {
    group::Group::set_current(None::<&group::Group>);
    let mut layout = fluid_ui::dialog_trackslip::make_window();
    group::Group::set_current(None::<&group::Group>);
    setup(&mut layout, track, samples, sample_rate);
    layout.editwindow.show();
    while layout.editwindow.shown() {
        app::wait();
    }
    if !EDIT_OK.load(Ordering::SeqCst) {
        return None;
    }
    Some(EDIT_SAMPLES.load(Ordering::SeqCst))
}

#[cfg(test)]
#[path = "track_slip_edit/tests.rs"]
mod tests;
