use super::fluid_setup::set_id;
use super::new_song::{mode_label, parse_leading_u32};
use super::*;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static EDIT_OK: AtomicBool = AtomicBool::new(false);
static EDIT_MODE: AtomicU32 = AtomicU32::new(2);
static EDIT_POSITION: AtomicU32 = AtomicU32::new(0);
static EDIT_MAX: AtomicU32 = AtomicU32::new(0);
static EDIT_RATE: AtomicU32 = AtomicU32::new(44_100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocateFields {
    pub hours: u32,
    pub minutes: u32,
    pub seconds: u32,
    pub subseconds: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocateField {
    Hours,
    Minutes,
    Seconds,
    Subseconds,
}

pub struct LocateEditResult {
    pub wamples: u32,
    pub name: String,
    pub use_as_range: bool,
}

pub fn channel_multiple(sample_rate: u32) -> u32 {
    if sample_rate >= 88_200 { 2 } else { 1 }
}

pub fn effective_rate(sample_rate: u32) -> u32 {
    let multiple = channel_multiple(sample_rate).max(1);
    sample_rate / multiple
}

pub fn subsecond_limit(mode: u32, sample_rate: u32) -> u32 {
    match mode {
        0 => 99,
        1 => effective_rate(sample_rate),
        _ => 29,
    }
}

pub fn fields_from_wamples(wamples: u32, sample_rate: u32, mode: u32) -> LocateFields {
    let rate = effective_rate(sample_rate);
    if rate == 0 {
        return LocateFields {
            hours: 0,
            minutes: 0,
            seconds: 0,
            subseconds: 0,
        };
    }
    let whole = u64::from(wamples / rate);
    let remainder = u64::from(wamples % rate);
    let subseconds = match mode {
        0 => remainder * 100 / u64::from(rate),
        1 => remainder,
        _ => remainder * 30 / u64::from(rate),
    };
    LocateFields {
        hours: u32::try_from(whole / 3600).unwrap_or(u32::MAX),
        minutes: u32::try_from(whole / 60 % 60).unwrap_or(u32::MAX),
        seconds: u32::try_from(whole % 60).unwrap_or(u32::MAX),
        subseconds: u32::try_from(subseconds)
            .unwrap_or(u32::MAX)
            .min(subsecond_limit(mode, sample_rate)),
    }
}

pub fn wamples_from_fields(
    fields: LocateFields,
    sample_rate: u32,
    mode: u32,
    max_wamples: u32,
) -> u32 {
    let rate = effective_rate(sample_rate);
    if rate == 0 {
        return 0;
    }
    let frames = match mode {
        0 => 100,
        1 => rate,
        _ => 30,
    }
    .max(1);
    let subseconds = fields.subseconds.min(subsecond_limit(mode, sample_rate));
    let whole_seconds =
        u64::from(fields.hours) * 3600 + u64::from(fields.minutes) * 60 + u64::from(fields.seconds);
    let total = whole_seconds * u64::from(rate)
        + u64::from(subseconds) * u64::from(rate) / u64::from(frames);
    u32::try_from(total).unwrap_or(u32::MAX).min(max_wamples)
}

pub fn replace_field(
    current: u32,
    sample_rate: u32,
    mode: u32,
    field: LocateField,
    value: u32,
    max_wamples: u32,
) -> u32 {
    let mut fields = fields_from_wamples(current, sample_rate, mode);
    match field {
        LocateField::Hours => fields.hours = value,
        LocateField::Minutes => fields.minutes = value,
        LocateField::Seconds => fields.seconds = value,
        LocateField::Subseconds => {
            fields.subseconds = value.min(subsecond_limit(mode, sample_rate))
        }
    }
    wamples_from_fields(fields, sample_rate, mode, max_wamples)
}

pub fn normalize_name(input: &str) -> String {
    let mut length = input.len().min(8);
    while length > 0 && !input.is_char_boundary(length) {
        length -= 1;
    }
    input[..length].to_owned()
}

fn hide_dialog() {
    if let Some(mut window) = app::widget_from_id::<window::Window>("locate_edit_window") {
        window.hide();
    }
}

fn int_input_value(id: &str) -> u32 {
    app::widget_from_id::<input::Input>(id)
        .and_then(|field| parse_leading_u32(&field.value()))
        .unwrap_or(0)
}

fn set_int_input(id: &str, value: u32) {
    if let Some(mut field) = app::widget_from_id::<input::Input>(id) {
        field.set_value(&value.to_string());
    }
}

fn refresh_fields() {
    let mode = EDIT_MODE.load(Ordering::SeqCst);
    let sample_rate = EDIT_RATE.load(Ordering::SeqCst);
    let position = EDIT_POSITION.load(Ordering::SeqCst);
    let fields = fields_from_wamples(position, sample_rate, mode);
    set_int_input("locate_edit_hours", fields.hours);
    set_int_input("locate_edit_minutes", fields.minutes);
    set_int_input("locate_edit_seconds", fields.seconds);
    set_int_input("locate_edit_subseconds", fields.subseconds);
}

fn refresh_mode_label() {
    let sample_rate = EDIT_RATE.load(Ordering::SeqCst);
    let label = mode_label(EDIT_MODE.load(Ordering::SeqCst), sample_rate);
    if let Some(mut button) = app::widget_from_id::<button::Button>("locate_edit_mode") {
        button.set_label(label);
    }
}

fn update_from_field(field: LocateField, id: &str) {
    let mode = EDIT_MODE.load(Ordering::SeqCst);
    let sample_rate = EDIT_RATE.load(Ordering::SeqCst);
    let max_wamples = EDIT_MAX.load(Ordering::SeqCst);
    let value = int_input_value(id);
    let position = replace_field(
        EDIT_POSITION.load(Ordering::SeqCst),
        sample_rate,
        mode,
        field,
        value,
        max_wamples,
    );
    EDIT_POSITION.store(position, Ordering::SeqCst);
    refresh_fields();
}

fn apply_all_fields() {
    let mode = EDIT_MODE.load(Ordering::SeqCst);
    let sample_rate = EDIT_RATE.load(Ordering::SeqCst);
    let max_wamples = EDIT_MAX.load(Ordering::SeqCst);
    let fields = LocateFields {
        hours: int_input_value("locate_edit_hours"),
        minutes: int_input_value("locate_edit_minutes"),
        seconds: int_input_value("locate_edit_seconds"),
        subseconds: int_input_value("locate_edit_subseconds"),
    };
    let position = wamples_from_fields(fields, sample_rate, mode, max_wamples);
    EDIT_POSITION.store(position, Ordering::SeqCst);
    refresh_fields();
}

pub fn setup(
    layout: &mut fluid_ui::dialog_setlocate,
    locate_index: usize,
    wamples: u32,
    name: &str,
    max_wamples: u32,
    sample_rate: u32,
) {
    set_id(&mut layout.editwindow, "locate_edit_window");
    set_id(&mut layout.button_ok, "locate_edit_ok");
    set_id(&mut layout.button_cancel, "locate_edit_cancel");
    set_id(&mut layout.hr, "locate_edit_hours");
    set_id(&mut layout.min, "locate_edit_minutes");
    set_id(&mut layout.sec, "locate_edit_seconds");
    set_id(&mut layout.subsec, "locate_edit_subseconds");
    set_id(&mut layout.button_mode, "locate_edit_mode");
    set_id(&mut layout.locname, "locate_edit_name");
    set_id(&mut layout.setasrange, "locate_edit_range");

    layout.hr.set_maximum_size(2);
    layout.min.set_maximum_size(2);
    layout.sec.set_maximum_size(2);
    layout.subsec.set_maximum_size(5);
    layout.locname.set_maximum_size(8);

    EDIT_OK.store(false, Ordering::SeqCst);
    EDIT_MODE.store(2, Ordering::SeqCst);
    EDIT_POSITION.store(wamples.min(max_wamples), Ordering::SeqCst);
    EDIT_MAX.store(max_wamples, Ordering::SeqCst);
    EDIT_RATE.store(sample_rate, Ordering::SeqCst);
    layout.button_mode.set_label("Frames");
    layout.locname.set_value(&normalize_name(name));
    if locate_index == 1 {
        layout.setasrange.set_label("Set as start of export range");
    }
    if locate_index == 2 {
        layout.setasrange.set_label("Set as end of export range");
    }
    if locate_index != 1 && locate_index != 2 {
        layout.setasrange.hide();
    }
    refresh_fields();

    layout
        .hr
        .set_callback(|_| update_from_field(LocateField::Hours, "locate_edit_hours"));
    layout
        .min
        .set_callback(|_| update_from_field(LocateField::Minutes, "locate_edit_minutes"));
    layout
        .sec
        .set_callback(|_| update_from_field(LocateField::Seconds, "locate_edit_seconds"));
    layout.subsec.set_callback(|_| {
        update_from_field(LocateField::Subseconds, "locate_edit_subseconds");
    });
    layout.button_mode.set_callback(|_| {
        let mode = (EDIT_MODE.load(Ordering::SeqCst) + 1) % 3;
        EDIT_MODE.store(mode, Ordering::SeqCst);
        refresh_mode_label();
        refresh_fields();
    });
    layout.locname.set_callback(|_| {
        if let Some(mut field) = app::widget_from_id::<input::Input>("locate_edit_name") {
            let normalized = normalize_name(&field.value());
            if normalized != field.value() {
                field.set_value(&normalized);
            }
        }
    });
    layout.button_ok.set_callback(|_| {
        apply_all_fields();
        if let Some(mut field) = app::widget_from_id::<input::Input>("locate_edit_name") {
            let normalized = normalize_name(&field.value());
            field.set_value(&normalized);
        }
        EDIT_OK.store(true, Ordering::SeqCst);
        hide_dialog();
    });
    layout.button_cancel.set_callback(|_| {
        EDIT_OK.store(false, Ordering::SeqCst);
        hide_dialog();
    });
}

pub fn show(
    locate_index: usize,
    wamples: u32,
    name: &str,
    max_wamples: u32,
    sample_rate: u32,
) -> Option<LocateEditResult> {
    group::Group::set_current(None::<&group::Group>);
    let mut layout = fluid_ui::dialog_setlocate::make_window();
    group::Group::set_current(None::<&group::Group>);
    setup(
        &mut layout,
        locate_index,
        wamples,
        name,
        max_wamples,
        sample_rate,
    );
    layout.editwindow.show();
    while layout.editwindow.shown() {
        app::wait();
    }
    if !EDIT_OK.load(Ordering::SeqCst) {
        return None;
    }
    let name = app::widget_from_id::<input::Input>("locate_edit_name")
        .map(|field| normalize_name(&field.value()))?;
    let use_as_range = app::widget_from_id::<button::CheckButton>("locate_edit_range")
        .is_some_and(|field| field.value());
    Some(LocateEditResult {
        wamples: EDIT_POSITION.load(Ordering::SeqCst),
        name,
        use_as_range,
    })
}

#[cfg(test)]
#[path = "locate_edit/tests.rs"]
mod tests;
