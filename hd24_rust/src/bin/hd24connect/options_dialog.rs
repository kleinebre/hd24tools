use super::fluid_setup::set_id;
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

static APPLIED: AtomicBool = AtomicBool::new(false);

const SAFETY_EXPLANATION: &str = "Explanation:\n\
- 'Use pure Alesis FST only':\n\
  Data written to HD24 drives will be compatible with the FST file system as designed by Alesis.\n\
- 'Permit HD24tools-specific extensions (Header stamping only)':\n\
  HD24tools may write a unique reference number to unused metadata space.\n\
- 'Permit HD24tools-specific extensions (Allow data storage on HD24)':\n\
  HD24tools may store information in a zero-track song on the HD24.\n\n\
Not all of the above features are built in yet.\n";

pub fn sanitize_filename_format(input: &str) -> String {
    const INVALID: [char; 4] = ['*', '?', '"', '|'];
    let mut filtered = String::with_capacity(input.len());
    let mut length = 0usize;
    for character in input.chars() {
        if INVALID.contains(&character) {
            continue;
        }
        let width = character.len_utf8();
        if length + width > 128 {
            break;
        }
        filtered.push(character);
        length += width;
    }
    filtered
}

pub fn clamp_choice(value: i32, default: u8, max: u8) -> u8 {
    if value < 0 {
        return default;
    }
    (value as u32).min(u32::from(max)) as u8
}

fn hide_dialog() {
    if let Some(mut window) = app::widget_from_id::<window::Window>("options_window") {
        window.hide();
    }
}

fn input_value(id: &str) -> Option<String> {
    app::widget_from_id::<input::Input>(id).map(|field| field.value())
}

fn choice_value(id: &str) -> Option<i32> {
    app::widget_from_id::<menu::Choice>(id).map(|choice| choice.value())
}

fn collect_options() -> Option<settings::Options> {
    Some(settings::Options {
        filename_format: sanitize_filename_format(&input_value("options_filename_format")?),
        catalog_locpoints: clamp_choice(choice_value("options_catalog_locpoints")?, 1, 2),
        catalog_songsize: clamp_choice(choice_value("options_catalog_songsize")?, 1, 3),
        safety_fstmode: clamp_choice(choice_value("options_safety_fstmode")?, 0, 2),
    })
}

pub fn setup(layout: &mut fluid_ui::dialog_options, current: &settings::Options) {
    set_id(&mut layout.optionswindow, "options_window");
    set_id(&mut layout.tabs, "options_tabs");
    set_id(&mut layout.tabCatalog, "options_tab_catalog");
    set_id(&mut layout.tabTransfers, "options_tab_transfers");
    set_id(&mut layout.tabSafety, "options_tab_safety");
    set_id(&mut layout.cat_locpoints, "options_catalog_locpoints");
    set_id(&mut layout.cat_songsize, "options_catalog_songsize");
    set_id(&mut layout.filenameformat, "options_filename_format");
    set_id(&mut layout.safety_fstmode, "options_safety_fstmode");
    set_id(&mut layout.safety_info, "options_safety_info");
    set_id(&mut layout.button_ok, "options_apply");
    set_id(&mut layout.button_cancel, "options_cancel");

    APPLIED.store(false, Ordering::SeqCst);
    let _ = layout.tabs.set_value(&layout.tabCatalog);
    layout
        .cat_locpoints
        .set_value(i32::from(current.catalog_locpoints));
    layout
        .cat_songsize
        .set_value(i32::from(current.catalog_songsize));
    layout
        .safety_fstmode
        .set_value(i32::from(current.safety_fstmode));
    layout.filenameformat.set_maximum_size(128);
    layout.filenameformat.set_value(&current.filename_format);

    layout.filenameformat.set_callback(|_| {
        if let Some(mut field) = app::widget_from_id::<input::Input>("options_filename_format") {
            let filtered = sanitize_filename_format(&field.value());
            if filtered != field.value() {
                field.set_value(&filtered);
            }
        }
    });
    layout
        .safety_info
        .set_callback(|_| dialog::message_default(SAFETY_EXPLANATION));
    layout.button_ok.set_callback(|_| {
        APPLIED.store(true, Ordering::SeqCst);
        hide_dialog();
    });
    layout.button_cancel.set_callback(|_| {
        APPLIED.store(false, Ordering::SeqCst);
        hide_dialog();
    });
}

pub fn show(current: &settings::Options) -> Option<settings::Options> {
    group::Group::set_current(None::<&group::Group>);
    let mut layout = fluid_ui::dialog_options::make_window();
    group::Group::set_current(None::<&group::Group>);
    setup(&mut layout, current);
    layout.optionswindow.show();
    while layout.optionswindow.shown() {
        app::wait();
    }
    if !APPLIED.load(Ordering::SeqCst) {
        return None;
    }
    collect_options()
}

#[cfg(test)]
#[path = "options_dialog/tests.rs"]
mod tests;
