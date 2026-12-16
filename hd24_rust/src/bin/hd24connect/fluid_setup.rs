use super::control::PeakMode;
use super::*;
use hd24_rust::{InputRoutingPreset, MIXER_CHANNELS};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

pub(crate) const MIXER_Y_OFFSET: i32 = 49;
pub(crate) const MIXER_STRIP_X: i32 = 17;
pub(crate) const MIXER_STRIP_PITCH: i32 = 23;

pub(crate) fn widget_pdial_drag_value(
    old: f64,
    start_y: i32,
    pointer_y: i32,
    min: f64,
    max: f64,
    fine: bool,
) -> f64 {
    let delta = (start_y - pointer_y) as f64;
    let dragsize = if fine { 2000.0 } else { 200.0 };
    (old + delta / dragsize * (max - min)).clamp(min, max)
}

const PDIAL_ANGLE1: f64 = 45.0;
const PDIAL_ANGLE2: f64 = 315.0;
const PDIAL_TICKS: i32 = 12;

pub(crate) fn pdial_color(r: u8, g: u8, b: u8, active: bool) -> enums::Color {
    if active {
        return enums::Color::from_rgb(r, g, b);
    }
    let inactive = |value: u8| (160 - (160 - i32::from(value)) / 3) as u8;
    enums::Color::from_rgb(inactive(r), inactive(b), inactive(b))
}

pub(crate) fn pdial_gradient_color(index: i32, size: i32, active: bool) -> enums::Color {
    let radius = f64::from(index) / f64::from(size.max(1));
    let shade = 1.0 - radius * radius;
    let grey = (140.0 + shade * 90.0) as u8;
    let blue = (140.0 + shade * 100.0) as u8;
    pdial_color(grey, grey, blue, active)
}

pub(crate) fn pdial_value_fraction(value: f64, min: f64, max: f64) -> f64 {
    let span = max - min;
    if span.abs() <= f64::EPSILON {
        return 0.0;
    }
    ((value - min) / span).clamp(0.0, 1.0)
}

pub(crate) fn pdial_needle_angle(fraction: f64) -> f64 {
    -(PDIAL_ANGLE2 - PDIAL_ANGLE1) * fraction - PDIAL_ANGLE1
}

pub(crate) fn pdial_scale_angle(tick: i32, fraction: f64) -> f64 {
    -f64::from(tick) / f64::from(PDIAL_TICKS) * 360.0 + pdial_needle_angle(fraction)
}

pub(crate) fn pdial_endpoint(cx: i32, cy: i32, size: i32, angle: f64) -> (i32, i32) {
    let half = f64::from(size) / 2.0;
    let radians = angle.to_radians();
    (
        (f64::from(cx) + half + half * radians.sin()) as i32,
        (f64::from(cy) + half + half * radians.cos()) as i32,
    )
}

fn draw_pdial_gradient(cx: i32, cy: i32, size: i32, from: f64, to: f64, active: bool) {
    let start = (f64::from(size) * from) as i32;
    let end = (f64::from(size) * to) as i32;
    for index in start..end {
        fltk::draw::set_draw_color(pdial_gradient_color(index, size, active));
        fltk::draw::draw_arc(
            cx + size / 2 - index / 2,
            cy + size / 2 - index / 2,
            index,
            index,
            0.0,
            360.0,
        );
    }
}

fn draw_pdial_face<D>(widget: &mut D)
where
    D: ValuatorExt + WidgetExt + WidgetBase + Clone + Send + Sync + 'static,
{
    let cx = widget.x();
    let cy = widget.y();
    let size = widget.w();
    let active = widget.active_r();
    let fraction = pdial_value_fraction(widget.value(), widget.minimum(), widget.maximum());

    fltk::draw::set_draw_color(pdial_color(190, 190, 200, active));
    fltk::draw::draw_pie(cx - 1, cy - 1, size + 2, widget.h() + 2, 0.0, 360.0);
    draw_pdial_gradient(cx, cy, size, 0.5, 1.0, active);

    fltk::draw::set_draw_color(pdial_color(220, 220, 250, active));
    for tick in 0..PDIAL_TICKS {
        let angle = pdial_scale_angle(tick, fraction);
        fltk::draw::draw_pie(cx, cy, size, widget.h(), angle + 267.0, angle + 273.0);
    }
    draw_pdial_gradient(cx, cy, size, 0.0, 0.75, active);

    fltk::draw::set_draw_color(pdial_color(0, 100, 200, active));
    for angle in [PDIAL_ANGLE1, PDIAL_ANGLE2] {
        let (x, y) = pdial_endpoint(cx, cy, size, angle);
        fltk::draw::draw_pie(x - 2, y - 2, 4, 4, 0.0, 360.0);
    }

    fltk::draw::push_matrix();
    fltk::draw::translate(f64::from(cx + size / 2), f64::from(cy + widget.h() / 2));
    fltk::draw::rotate(pdial_needle_angle(fraction) - 90.0);
    fltk::draw::translate(f64::from(size / 2), 0.0);
    fltk::draw::set_draw_color(pdial_color(0, 0, 0, active));
    fltk::draw::begin_polygon();
    fltk::draw::vertex(-10.0, -4.0);
    fltk::draw::vertex(-10.0, 4.0);
    fltk::draw::vertex(0.0, 0.0);
    fltk::draw::end_polygon();
    fltk::draw::pop_matrix();
}

pub(crate) fn configure_pdial<D>(dial: &mut D)
where
    D: ValuatorExt + WidgetExt + WidgetBase + Clone + Send + Sync + 'static,
{
    let anchor = Arc::new(Mutex::new((dial.value(), 0)));
    let push_anchor = Arc::clone(&anchor);
    let drag_anchor = Arc::clone(&anchor);
    dial.super_handle_first(false);
    dial.handle(move |widget, event| match event {
        enums::Event::Push => {
            let mut guard = match push_anchor.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            *guard = (widget.value(), app::event_y());
            true
        }
        enums::Event::Drag => {
            let (old_value, start_y) = match drag_anchor.lock() {
                Ok(guard) => *guard,
                Err(poisoned) => *poisoned.into_inner(),
            };
            let fine = !app::event_state().contains(enums::Shortcut::Button1);
            let value = widget_pdial_drag_value(
                old_value,
                start_y,
                app::event_y(),
                widget.minimum(),
                widget.maximum(),
                fine,
            );
            widget.set_value(value);
            widget.redraw();
            if widget.trigger() != enums::CallbackTrigger::Never {
                widget.do_callback();
            }
            true
        }
        enums::Event::Released => {
            if widget.trigger() == enums::CallbackTrigger::Never {
                widget.do_callback();
            }
            true
        }
        _ => false,
    });
    dial.draw(draw_pdial_face::<D>);
}

fn configure_fader(fader: &mut valuator::Slider) {
    fader.set_frame(enums::FrameType::FlatBox);
    fader.set_align(enums::Align::Center);
    fader.set_type(valuator::SliderType::VerticalNice);
    fader.set_range(127.0, 0.0);
    fader.set_step(1.0, 1);
    fader.set_value(90.0);
    fader.set_color(enums::Color::from_rgbi(8));
    fader.clear_visible_focus();
    set_gif(fader, "fader.gif");
}

const MIXER_METER_BACKGROUND: enums::Color = enums::Color::from_rgb(192, 192, 192);

fn mixer_meter_percent(peak: f32) -> f64 {
    if !peak.is_finite() || peak <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * f64::from(peak).log10();
    let pct = (100.0 + db * 100.0 / 60.0).clamp(0.0, 100.0);
    if pct < 0.0001 {
        return 0.0;
    }
    pct
}

pub(crate) fn mixer_meter_top(y: i32, pct: f64) -> i32 {
    let pct = pct.clamp(0.0, 100.0) / 100.0;
    y + 128 - (pct * 128.0) as i32
}

fn configure_mixer_meter(meter: &mut valuator::Slider) {
    meter.set_range(0.0, 100.0);
    meter.set_value(0.0);
    meter.set_frame(enums::FrameType::NoBox);
    meter.clear_visible_focus();
    meter.draw(|widget| {
        let zro = widget.y();
        let bot = zro + 128;
        let top = mixer_meter_top(zro, widget.value());
        let mut myx = widget.x();

        fltk::draw::draw_rect_fill(myx, zro, widget.w(), widget.h(), MIXER_METER_BACKGROUND);

        fltk::draw::set_draw_color(enums::Color::from_rgb(0, 255, 0));
        fltk::draw::draw_line(myx, top, myx, bot);
        myx += 1;
        fltk::draw::draw_line(myx, top, myx, bot);
        myx -= 1;

        fltk::draw::set_draw_color(enums::Color::Black);
        fltk::draw::draw_line(myx, zro, myx, top);
        myx += 1;
        fltk::draw::draw_line(myx, zro, myx, top);
    });
}

const DRIVE_IDS: [(&str, &str); 15] = [
    ("drive1button", "drive1button"),
    ("drive2button", "drive2button"),
    ("drivename", "drive_name"),
    ("drivesafety_readonly", "drivesafety_readonly"),
    ("drivesafety_readwrite", "drivesafety_readwrite"),
    ("fsversion", "drive_version"),
    ("number_of_projects", "drive_projects"),
    ("rename_drive", "drive_rename"),
    ("freespace", "drive_free_space"),
    ("atrate", "drive_rate"),
    ("attracks", "drive_tracks"),
    ("catalog", "drive_catalog"),
    ("delete_driveimage", "drive_delete_image"),
    ("create_driveimage", "drive_new_image"),
    ("statusmsg", "status_message"),
];

const SONG_IDS: [(&str, &str); 23] = [
    ("songname", "song_name"),
    ("number_of_tracks", "song_tracks"),
    ("sample_rate", "song_sample_rate"),
    ("bitdepth", "song_bit_depth"),
    ("duration", "song_duration"),
    ("rename_song", "song_rename"),
    ("locatepoints", "song_locate_points"),
    ("button_setlocatepoint", "song_edit_locate"),
    ("button_golocatepoint", "song_go_locate"),
    ("song_track_slip", "song_track_slip"),
    ("button_edit_track_slip", "song_edit_track_slip"),
    ("button_track_slip_minus", "song_track_slip_minus"),
    ("button_track_slip_reset", "song_track_slip_reset"),
    ("button_track_slip_plus", "song_track_slip_plus"),
    ("writeprotected", "song_write_protected"),
    ("number_of_songs", "project_songs"),
    ("projectname", "project_name"),
    ("rename_project", "project_rename"),
    ("song_messages", "song_messages"),
    ("delete_project", "project_delete"),
    ("delete_song", "song_delete"),
    ("create_project", "project_create"),
    ("create_song", "song_create"),
];

const COPY_IDS: [(&str, &str); 39] = [
    ("tabCopyToPC", "copy_tab"),
    ("button_invert_tracks", "copy_invert_tracks"),
    ("projectdir", "copy_project_dir"),
    ("fileformat", "copy_format"),
    ("autosplit", "copy_autosplit"),
    ("sizelimit", "copy_split_bytes"),
    ("customrate", "copy_custom_rate"),
    ("ratechoice", "copy_ratechoice"),
    ("stamprate", "copy_sample_rate"),
    ("sizelimitdropdown", "copy_split_choice"),
    ("transfersource_mixleft", "copy_mix_left"),
    ("transfersource_mixright", "copy_mix_right"),
    ("transfersource", "copy_source"),
    ("button_transfertopc", "copy_transfer"),
    ("fromto", "copy_range_dialog"),
    ("track01", "copy_track_01"),
    ("track02", "copy_track_02"),
    ("track03", "copy_track_03"),
    ("track04", "copy_track_04"),
    ("track05", "copy_track_05"),
    ("track06", "copy_track_06"),
    ("track07", "copy_track_07"),
    ("track08", "copy_track_08"),
    ("track09", "copy_track_09"),
    ("track10", "copy_track_10"),
    ("track11", "copy_track_11"),
    ("track12", "copy_track_12"),
    ("track13", "copy_track_13"),
    ("track14", "copy_track_14"),
    ("track15", "copy_track_15"),
    ("track16", "copy_track_16"),
    ("track17", "copy_track_17"),
    ("track18", "copy_track_18"),
    ("track19", "copy_track_19"),
    ("track20", "copy_track_20"),
    ("track21", "copy_track_21"),
    ("track22", "copy_track_22"),
    ("track23", "copy_track_23"),
    ("track24", "copy_track_24"),
];

const TO_HD24_IDS: [(&str, &str); 56] = [
    ("tab_tohd24", "to_hd24_tab"),
    ("button_transfertohd24", "to_hd24_transfer"),
    ("stop_transfer", "transfer_cancel"),
    ("filename1", "to_hd24_file_01"),
    ("filename2", "to_hd24_file_02"),
    ("filename3", "to_hd24_file_03"),
    ("filename4", "to_hd24_file_04"),
    ("filename5", "to_hd24_file_05"),
    ("filename6", "to_hd24_file_06"),
    ("filename7", "to_hd24_file_07"),
    ("filename8", "to_hd24_file_08"),
    ("filename9", "to_hd24_file_09"),
    ("filename10", "to_hd24_file_10"),
    ("filename11", "to_hd24_file_11"),
    ("filename12", "to_hd24_file_12"),
    ("filename13", "to_hd24_file_13"),
    ("filename14", "to_hd24_file_14"),
    ("filename15", "to_hd24_file_15"),
    ("filename16", "to_hd24_file_16"),
    ("filename17", "to_hd24_file_17"),
    ("filename18", "to_hd24_file_18"),
    ("filename19", "to_hd24_file_19"),
    ("filename20", "to_hd24_file_20"),
    ("filename21", "to_hd24_file_21"),
    ("filename22", "to_hd24_file_22"),
    ("filename23", "to_hd24_file_23"),
    ("filename24", "to_hd24_file_24"),
    ("button_moveup", "to_hd24_move_up"),
    ("button_movedown", "to_hd24_move_down"),
    ("button_load", "to_hd24_load"),
    ("button_clear", "to_hd24_clear"),
    ("trackaction1", "to_hd24_action_01"),
    ("trackaction2", "to_hd24_action_02"),
    ("trackaction3", "to_hd24_action_03"),
    ("trackaction4", "to_hd24_action_04"),
    ("trackaction5", "to_hd24_action_05"),
    ("trackaction6", "to_hd24_action_06"),
    ("trackaction7", "to_hd24_action_07"),
    ("trackaction8", "to_hd24_action_08"),
    ("trackaction9", "to_hd24_action_09"),
    ("trackaction10", "to_hd24_action_10"),
    ("trackaction11", "to_hd24_action_11"),
    ("trackaction12", "to_hd24_action_12"),
    ("trackaction13", "to_hd24_action_13"),
    ("trackaction14", "to_hd24_action_14"),
    ("trackaction15", "to_hd24_action_15"),
    ("trackaction16", "to_hd24_action_16"),
    ("trackaction17", "to_hd24_action_17"),
    ("trackaction18", "to_hd24_action_18"),
    ("trackaction19", "to_hd24_action_19"),
    ("trackaction20", "to_hd24_action_20"),
    ("trackaction21", "to_hd24_action_21"),
    ("trackaction22", "to_hd24_action_22"),
    ("trackaction23", "to_hd24_action_23"),
    ("trackaction24", "to_hd24_action_24"),
    ("tohd24_startoffset", "to_hd24_offset"),
];

const HD24_TO_HD24_IDS: [(&str, &str); 7] = [
    ("hd24_to_hd24_source_drive", "hd24_to_hd24_source_drive"),
    ("hd24_to_hd24_source_project", "hd24_to_hd24_source_project"),
    ("hd24_to_hd24_source_song", "hd24_to_hd24_source_song"),
    ("hd24_to_hd24_target_drive", "hd24_to_hd24_target_drive"),
    ("hd24_to_hd24_target_project", "hd24_to_hd24_target_project"),
    ("hd24_to_hd24_target_song", "hd24_to_hd24_target_song"),
    ("button_hd24_to_hd24_transfer", "hd24_to_hd24_transfer"),
];

#[allow(dead_code)]
pub const HELP_BUTTON_IDS: [&str; 6] = [
    "help_drive_info",
    "help_drive_safety",
    "help_locate_points",
    "help_split_size",
    "help_rate_stamp",
    "help_transfer_to_hd24",
];

const DRIVE_SAFETY_HELP: &str = "In 'Read only' mode, HD24connect will never write to HD24 drives.\n\
    This guarantees safe operation and therefore it's the recommended\n\
    setting if you typically only transfer from HD24 drives to your\n\
    computer but not the other way around.\n\n\
    By enabling 'Read/write' mode, you permit HD24connect to write\n\
    to HD24 drives.\n\n\
    As this is the first public beta version with write support,\n\
    please adapt a safe workflow that guarantees that you have\n\
    backups of any important audio you may have. If you run into any \n\
    write support issues at all, please report them to the author of\n\
    this program as soon as possible.\n\n\
    Thank you for taking the time to read this.";

const LOCATE_POINTS_HELP: &str = "When a song is selected, the Save... and Load... buttons\n\
    allow you to save locate points to file and to load them\n\
    back from file again. The intended purpose is to permit \n\
    exporting identical time ranges across drives in multi-\n\
    drive recordings.";

const SPLIT_SIZE_HELP: &str = "This option allows you to limit the size of exported files. \n\
    In the dropdown box, the following units are used:\n\n\
    MB - Megabyte, 1000x1000 bytes\n\
    GB - Gigabyte, 1000x1000x1000 bytes\n\
    GiB - Binary Gigabyte or Gibibyte, 1024x1024x1024 bytes\n\n\
    In any situation, the actual byte count is displayed on the right.";

const RATE_STAMP_HELP: &str = "Stamping files with another sample rates allows you \n\
    to export files with a sample rate that differs from the sample \n\
    rate at which the song was recorded. When using this option, \n\
    note that no resampling takes place; both the pitch and playback \n\
    speed will change compared to the original sample rate. ";

const TRANSFER_TO_HD24_HELP: &str = "To transfer files to the HD24, load one or more files.\n\
    Each file will be assigned to an empty track slot.\n\n\
    Before transferring, you will be able to rearrange the\n\
    order of the tracks by clicking on one or more tracks\n\
    and clicking the up or down arrow buttons.\n\n\
    When a track slot is empty, the existing track will be\n\
    preserved, unless 'Erase' or 'SMPTE' is selected on \n\
    the right of the track.\n\n\
    When a file to transfer contains multiple tracks, you\n\
    can choose to mixdown the file to mono (the default), \n\
    or you can select the track that you want to transfer \n\
    to the HD24 drive.\n\n\
    The 'Offset' field allows you to specify how far into \n\
    the song writing will start. This permits you to use\n\
    audio from several sources to fill up one song, and is\n\
    for example useful to re-combine the parts resulting \n\
    from auto-splitting back into one long recording.\n";

pub fn help_text(id: &str) -> Option<&'static str> {
    match id {
        "help_drive_safety" => Some(DRIVE_SAFETY_HELP),
        "help_locate_points" => Some(LOCATE_POINTS_HELP),
        "help_split_size" => Some(SPLIT_SIZE_HELP),
        "help_rate_stamp" => Some(RATE_STAMP_HELP),
        "help_transfer_to_hd24" => Some(TRANSFER_TO_HD24_HELP),
        _ => None,
    }
}

pub fn drive_info_text(catalog: Option<&DriveCatalog>) -> String {
    let Some(catalog) = catalog else {
        return "No device is currently selected.".to_owned();
    };
    if catalog.path.as_os_str().is_empty() {
        return "No device is currently selected.".to_owned();
    }
    let physical = is_block_device_path(&catalog.path);
    let volume = if physical {
        "Volume is a physical device. "
    } else {
        "Volume is a drive image. "
    };
    format!(
        "Additional device information\nDevice name: {}\n{}\n",
        catalog.path.display(),
        volume
    )
}

fn is_block_device_path(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::metadata(path)
            .map(|metadata| metadata.file_type().is_block_device())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

pub fn set_id<W>(widget: &mut W, id: &str)
where
    W: fltk::prelude::WidgetExt + fltk::app::WidgetId<W> + Clone + Send + Sync,
{
    widget.set_id(id);
}

pub fn setup(layout: &mut fluid_ui::HD24Layout) {
    layout.mainwindow.hide();
    assign_ids(layout);
    add_missing_widgets(layout);
    configure_drive_safety(layout);
    configure_duration_hint(layout);
    populate_choices(layout);
    wire_help_buttons(layout);
    setup_to_hd24_arrows(layout);
    wire_callbacks(layout);
}

pub fn attach_drive(layout: &mut fluid_ui::HD24Layout, tabs: &mut group::Tabs) {
    layout.Tabs.remove(&layout.tabDrive);
    layout.Tabs.remove(&layout.songinfogroup);
    tabs.add(&layout.tabDrive);
    tabs.add(&layout.songinfogroup);
}

pub fn attach_copy(layout: &mut fluid_ui::HD24Layout, tabs: &mut group::Tabs) {
    layout.Tabs.remove(&layout.tabCopyToPC);
    tabs.add(&layout.tabCopyToPC);
}

pub fn attach_to_hd24(layout: &mut fluid_ui::HD24Layout, tabs: &mut group::Tabs) {
    layout.Tabs.remove(&layout.tab_tohd24);
    tabs.add(&layout.tab_tohd24);
}

pub fn attach_hd24_to_hd24(layout: &mut fluid_ui::HD24Layout, tabs: &mut group::Tabs) {
    layout.Tabs.remove(&layout.tab_hd24_to_hd24);
    tabs.add(&layout.tab_hd24_to_hd24);
}

fn setup_to_hd24_arrows(layout: &mut fluid_ui::HD24Layout) {
    set_gif(&mut layout.button_moveup, "up.gif");
    set_gif(&mut layout.button_movedown, "down.gif");
}

pub fn attach_recorder(layout: &mut fluid_ui::HD24Layout, tabs: &mut group::Tabs) {
    group::Group::set_current(None::<&group::Group>);
    let mut recorder_layout = fluid_ui::RecorderLayout::make_window();
    group::Group::set_current(None::<&group::Group>);
    recorder_layout.recordergroup.hide();
    setup_recorder_layout(&mut recorder_layout);
    reparent_children(&mut recorder_layout.recordergroup, &mut layout.recorder, 0);
    add_recorder_bridges(&mut layout.recorder);
    layout.Tabs.remove(&layout.tabRecorder);
    tabs.add(&layout.tabRecorder);
    layout.recorder.set_pos(0, 85);
    recorder::refresh();
}

pub fn attach_mixer(layout: &mut fluid_ui::HD24Layout, tabs: &mut group::Tabs) {
    group::Group::set_current(None::<&group::Group>);
    let mut mixer_layout = fluid_ui::MixerLayout::make_window();
    group::Group::set_current(None::<&group::Group>);
    mixer_layout.mixgroup.hide();
    setup_mixer_layout(&mut mixer_layout);
    reparent_children(
        &mut mixer_layout.mixgroup,
        &mut layout.mixer,
        MIXER_Y_OFFSET,
    );
    add_mixer_bridges(&mut layout.mixer);
    layout.Tabs.remove(&layout.tabMixer);
    tabs.add(&layout.tabMixer);
    mixer::refresh();
}

fn reparent_children(source: &mut impl GroupExt, target: &mut group::Group, dy: i32) {
    let children: Vec<fltk::widget::Widget> = (0..source.children())
        .filter_map(|index| source.child(index))
        .collect();
    for mut child in children {
        source.remove(&child);
        target.add(&child);
        if dy != 0 {
            child.set_pos(child.x(), child.y() + dy);
        }
    }
}

fn load_gif(name: &str) -> Option<image::GifImage> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("ui/images")
        .join(name);
    image::GifImage::load(path).ok()
}

fn set_gif<W>(widget: &mut W, name: &str)
where
    W: WidgetExt + fltk::app::WidgetId<W> + Clone + Send + Sync + 'static,
{
    if let Some(gif) = load_gif(name) {
        widget.set_image(Some(gif));
    }
}

fn set_deimage<W>(widget: &mut W, name: &str)
where
    W: WidgetExt + fltk::app::WidgetId<W> + Clone + Send + Sync + 'static,
{
    if let Some(gif) = load_gif(name) {
        widget.set_deimage(Some(gif));
    }
}

/// GIF roles for a two-state image button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ToggleArtwork {
    /// GIF shown for the current button state.
    pub image: &'static str,
    /// GIF used while the button is inactive.
    pub deimage: &'static str,
    /// GIF recorded as currently visible.
    pub display: &'static str,
}

/// Select up/down artwork from the button value, as in the C++ image buttons.
pub(crate) fn toggle_artwork(up: &'static str, down: &'static str, lit: bool) -> ToggleArtwork {
    let display = if lit { down } else { up };
    ToggleArtwork {
        image: display,
        deimage: display,
        display,
    }
}

fn visual_gif_cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn visual_image_cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn visual_deimage_cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn visual_button_cache() -> &'static Mutex<HashMap<String, bool>> {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn visual_led_cache() -> &'static Mutex<HashMap<String, bool>> {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn visual_selection_cache() -> &'static Mutex<HashMap<String, bool>> {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn recorder_blink_counter() -> &'static Mutex<u32> {
    static COUNTER: OnceLock<Mutex<u32>> = OnceLock::new();
    COUNTER.get_or_init(|| Mutex::new(0))
}

const RECORDER_BLINK_RATE: u32 = 25;
const RECORDER_BLINK_ON: u32 = 8;

fn armed_rec_led_visible(
    armed: bool,
    state: &hd24_rust::RecorderState,
    blink_counter: u32,
) -> bool {
    let solid = state.recording && !state.rehearsal;
    armed && (solid || blink_counter >= RECORDER_BLINK_ON)
}

fn next_recorder_blink_counter() -> u32 {
    let mut counter = match recorder_blink_counter().lock() {
        Ok(counter) => counter,
        Err(poisoned) => poisoned.into_inner(),
    };
    *counter = (*counter + 1) % RECORDER_BLINK_RATE;
    *counter
}

#[cfg(test)]
pub fn set_recorder_blink_counter_for_test(value: u32) {
    let mut counter = match recorder_blink_counter().lock() {
        Ok(counter) => counter,
        Err(poisoned) => poisoned.into_inner(),
    };
    *counter = value % RECORDER_BLINK_RATE;
}

#[cfg(test)]
pub fn led_visible(id: &str) -> bool {
    let Some(cache) = visual_led_cache().lock().ok() else {
        return false;
    };
    cache.get(id).copied().unwrap_or(false)
}

fn track_selected_cached(id: &str) -> bool {
    let Some(cache) = visual_selection_cache().lock().ok() else {
        return false;
    };
    cache.get(id).copied().unwrap_or(false)
}

#[cfg(test)]
pub fn visual_track_selected(id: &str) -> bool {
    track_selected_cached(id)
}

#[cfg(test)]
const LONG_CLICK_DURATION: Duration = Duration::from_millis(50);
#[cfg(not(test))]
const LONG_CLICK_DURATION: Duration = Duration::from_secs(2);

const TRACK_SLIP_HOLD_INTERVAL: Duration = Duration::from_millis(200);

struct ArmPress {
    timeout: Option<usize>,
    fired: bool,
}

fn arm_hold_command(track: u32) -> Command {
    let index = track.saturating_sub(1) as usize;
    if let Some(last) = recorder::last_arm_track()
        && last != index
        && last < MAX_TRACKS
        && index < MAX_TRACKS
    {
        let armed = !recorder::state().armed.get(index).copied().unwrap_or(false);
        let start = last.min(index) as u32 + 1;
        let end = last.max(index) as u32 + 1;
        return Command::Recorder(RecorderCommand::ArmRange(start, end, armed));
    }
    Command::Recorder(RecorderCommand::ArmToggle(track))
}

pub fn arm_click_command(track: u32, held: Duration) -> Command {
    if held >= LONG_CLICK_DURATION {
        return arm_hold_command(track);
    }
    Command::Recorder(RecorderCommand::ArmToggle(track))
}

fn jog_last_x() -> &'static Mutex<i32> {
    static LAST_X: OnceLock<Mutex<i32>> = OnceLock::new();
    LAST_X.get_or_init(|| Mutex::new(0))
}

pub fn jog_drag_delta(current_x: i32) -> i32 {
    let mut last_x = match jog_last_x().lock() {
        Ok(last_x) => last_x,
        Err(poisoned) => poisoned.into_inner(),
    };
    let delta = current_x.saturating_sub(*last_x);
    *last_x = current_x;
    delta
}

pub fn jog_event_delta(event: enums::Event, current_x: i32) -> Option<i32> {
    if event != enums::Event::Drag {
        set_jog_last_x(current_x);
        return None;
    }
    Some(jog_drag_delta(current_x))
}

pub fn set_jog_last_x(x: i32) {
    let mut last_x = match jog_last_x().lock() {
        Ok(last_x) => last_x,
        Err(poisoned) => poisoned.into_inner(),
    };
    *last_x = x;
}

#[cfg(test)]
pub fn visual_gif(id: &str) -> Option<String> {
    let cache = visual_gif_cache().lock().ok()?;
    cache.get(id).cloned()
}

/// Return the cached image and deimage GIF names for tests.
#[cfg(test)]
pub fn visual_gif_pair(id: &str) -> Option<(String, String)> {
    let image = visual_image_cache().lock().ok()?.get(id).cloned()?;
    let deimage = visual_deimage_cache().lock().ok()?.get(id).cloned()?;
    Some((image, deimage))
}

#[cfg(test)]
pub fn visual_button_value(id: &str) -> Option<bool> {
    let cache = visual_button_cache().lock().ok()?;
    cache.get(id).copied()
}

pub fn force_visual_button(id: &str, value: bool) {
    if let Ok(mut cache) = visual_button_cache().lock() {
        cache.remove(id);
    }
    set_visual_button(id, value);
}

#[cfg(test)]
pub fn reset_visual_cache() {
    if let Ok(mut cache) = visual_gif_cache().lock() {
        cache.clear();
    }
    if let Ok(mut cache) = visual_image_cache().lock() {
        cache.clear();
    }
    if let Ok(mut cache) = visual_deimage_cache().lock() {
        cache.clear();
    }
    if let Ok(mut cache) = visual_button_cache().lock() {
        cache.clear();
    }
    if let Ok(mut cache) = visual_led_cache().lock() {
        cache.clear();
    }
    if let Ok(mut cache) = visual_selection_cache().lock() {
        cache.clear();
    }
    set_recorder_blink_counter_for_test(0);
    set_jog_last_x(0);
    recorder::reset_arm_history();
    let mut state = lcd_state();
    state.saved = [b' '; 32];
    state.countdown = 0;
    drop(state);
    recorder::reset_peak_state();
}

/// Set a recorder seven-segment image through the shared visual cache.
pub fn set_recorder_visual_gif(id: &str, gif: &str) {
    set_visual_gif::<frame::Frame>(id, gif);
}

const SEG_DASH_GIF: &str = "7seg_-.gif";
const SMALL_SEG_DASH_GIF: &str = "7seg_small_-.gif";
const TIMECODE_SEGMENT_IDS: [(&str, usize); 8] = [
    ("recorder_visual_ho1", 0),
    ("recorder_visual_ho2", 1),
    ("recorder_visual_mi1", 2),
    ("recorder_visual_mi2", 3),
    ("recorder_visual_se1", 4),
    ("recorder_visual_se2", 5),
    ("recorder_visual_fr1", 6),
    ("recorder_visual_fr2", 7),
];
const FREESPACE_SEGMENT_IDS: [&str; 2] =
    ["recorder_visual_freespace1", "recorder_visual_freespace2"];

/// Blank all timecode and free-space seven-segment displays with dashes.
pub fn dash_7seg_chars() {
    for (id, _) in TIMECODE_SEGMENT_IDS {
        set_recorder_visual_gif(id, SEG_DASH_GIF);
    }
    for id in FREESPACE_SEGMENT_IDS {
        set_recorder_visual_gif(id, SMALL_SEG_DASH_GIF);
    }
}

fn set_visual_gif<W>(id: &str, gif: &str)
where
    W: WidgetExt + fltk::app::WidgetId<W> + Clone + Send + Sync + 'static,
{
    let mut cache = match visual_gif_cache().lock() {
        Ok(cache) => cache,
        Err(poisoned) => poisoned.into_inner(),
    };
    let mut image_cache = match visual_image_cache().lock() {
        Ok(cache) => cache,
        Err(poisoned) => poisoned.into_inner(),
    };
    if cache.get(id).is_some_and(|value| value.as_str() == gif) {
        image_cache.insert(id.to_owned(), gif.to_owned());
        return;
    }
    if let Some(mut widget) = app::widget_from_id::<W>(id) {
        set_gif(&mut widget, gif);
        widget.redraw();
    }
    cache.insert(id.to_owned(), gif.to_owned());
    image_cache.insert(id.to_owned(), gif.to_owned());
}

fn set_visual_button_of<W>(id: &str, value: bool)
where
    W: ButtonExt + WidgetExt + fltk::app::WidgetId<W> + Clone + Send + Sync + 'static,
{
    let mut cache = match visual_button_cache().lock() {
        Ok(cache) => cache,
        Err(poisoned) => poisoned.into_inner(),
    };
    if cache.get(id) == Some(&value) {
        return;
    }
    if let Some(mut widget) = app::widget_from_id::<W>(id) {
        widget.set_value(value);
        widget.redraw();
    }
    cache.insert(id.to_owned(), value);
}

fn set_visual_deimage<W>(id: &str, gif: &str)
where
    W: WidgetExt + fltk::app::WidgetId<W> + Clone + Send + Sync + 'static,
{
    let mut cache = match visual_deimage_cache().lock() {
        Ok(cache) => cache,
        Err(poisoned) => poisoned.into_inner(),
    };
    if cache.get(id).is_some_and(|value| value.as_str() == gif) {
        return;
    }
    if let Some(mut widget) = app::widget_from_id::<W>(id) {
        set_deimage(&mut widget, gif);
        widget.redraw();
    }
    cache.insert(id.to_owned(), gif.to_owned());
}

fn set_toggle_gif<W>(id: &str, up_gif: &'static str, down_gif: &'static str, lit: bool)
where
    W: WidgetExt + fltk::app::WidgetId<W> + Clone + Send + Sync + 'static,
{
    let artwork = toggle_artwork(up_gif, down_gif, lit);
    set_visual_gif::<W>(id, artwork.image);
    set_visual_deimage::<W>(id, artwork.deimage);
}

fn sync_toggle_button(id: &str, up_gif: &'static str, down_gif: &'static str, lit: bool) {
    set_visual_button(id, lit);
    set_toggle_gif::<button::Button>(id, up_gif, down_gif, lit);
}

pub(crate) fn apply_set_locate_highlight(value: bool) {
    set_visual_button("recorder_visual_setlocate", value);
    set_visual_gif::<button::Button>(
        "recorder_visual_setlocate",
        if value {
            "button_lrc_dn.gif"
        } else {
            "button_lrc.gif"
        },
    );
    for id in [
        "recorder_visual_loopstart",
        "recorder_visual_loopend",
        "recorder_visual_punchin",
        "recorder_visual_punchout",
    ] {
        set_visual_gif::<button::Button>(
            id,
            if value {
                "button_lrc_led_on.gif"
            } else {
                "button_lrc_led.gif"
            },
        );
    }
}

fn align_lrc_button<W: WidgetExt>(widget: &mut W, align: enums::Align) {
    widget.set_align(enums::Align::ImageBackdrop | align);
}

fn setup_recorder_layout(layout: &mut fluid_ui::RecorderLayout) {
    // Buttons with a custom `.handle()` must not use `wire_recorder_transport`:
    // fltk runs the callback in addition to the custom handler. Give them an id
    // and gif only, then dispatch from the handler.
    set_id(&mut layout.button_play, "recorder_visual_play");
    set_gif(&mut layout.button_play, "button_play.gif");
    layout.button_play.set_type(button::ButtonType::Normal);
    layout.button_play.handle(|_, event| match event {
        enums::Event::Push => {
            if app::event_button() == app::MouseButton::Right as i32 {
                recorder::play_button_right_press();
            } else {
                recorder::play_button_press();
            }
            true
        }
        enums::Event::Released => {
            if app::event_button() != app::MouseButton::Right as i32 {
                recorder::play_button_release();
            }
            true
        }
        enums::Event::Leave => {
            recorder::play_button_release();
            true
        }
        _ => false,
    });
    set_id(&mut layout.button_stop, "recorder_visual_stop");
    set_gif(&mut layout.button_stop, "button_stop.gif");
    layout.button_stop.set_type(button::ButtonType::Normal);
    layout.button_stop.handle(|_, event| match event {
        enums::Event::Push => {
            if app::event_button() == app::MouseButton::Right as i32 {
                recorder::stop_button_right_press();
            } else {
                recorder::stop_button_press();
            }
            true
        }
        enums::Event::Released => {
            if app::event_button() != app::MouseButton::Right as i32 {
                recorder::stop_button_release();
            }
            true
        }
        enums::Event::Leave => {
            recorder::stop_button_release();
            true
        }
        _ => false,
    });
    set_id(&mut layout.button_rew, "recorder_visual_rew");
    set_gif(&mut layout.button_rew, "button_rew.gif");
    layout.button_rew.set_type(button::ButtonType::Normal);
    layout.button_rew.handle(|_, event| match event {
        enums::Event::Push => {
            if app::event_button() != app::MouseButton::Right as i32 {
                recorder::rewind_button_press();
            }
            true
        }
        enums::Event::Released => {
            if app::event_button() != app::MouseButton::Right as i32 {
                recorder::rewind_button_release();
            }
            true
        }
        enums::Event::Leave => {
            recorder::rewind_button_release();
            true
        }
        _ => false,
    });
    set_id(&mut layout.button_ffwd, "recorder_visual_ffwd");
    set_gif(&mut layout.button_ffwd, "button_ffwd.gif");
    layout.button_ffwd.set_type(button::ButtonType::Normal);
    layout.button_ffwd.handle(|_, event| match event {
        enums::Event::Push => {
            if app::event_button() != app::MouseButton::Right as i32 {
                recorder::fast_forward_button_press();
            }
            true
        }
        enums::Event::Released => {
            if app::event_button() != app::MouseButton::Right as i32 {
                recorder::fast_forward_button_release();
            }
            true
        }
        enums::Event::Leave => {
            recorder::fast_forward_button_release();
            true
        }
        _ => false,
    });
    set_id(&mut layout.button_rec, "recorder_visual_rec");
    set_gif(&mut layout.button_rec, "button_rec_up_off.gif");
    layout.button_rec.handle(|_, event| match event {
        enums::Event::Push => {
            if app::event_button() == app::MouseButton::Right as i32 {
                recorder::toggle_hold(recorder::HeldButton::Record);
            } else {
                recorder::rec_button_press();
            }
            true
        }
        enums::Event::Released => {
            if app::event_button() != app::MouseButton::Right as i32 {
                recorder::rec_button_release();
            }
            true
        }
        enums::Event::Leave => {
            recorder::rec_button_release();
            true
        }
        _ => false,
    });
    set_id(&mut layout.button_autoinput, "recorder_visual_auto_input");
    layout.button_autoinput.set_callback(|widget| {
        send_command(Command::Recorder(RecorderCommand::AutoInput(
            widget.value(),
        )));
    });
    set_id(&mut layout.button_autorec, "recorder_visual_auto_rec");
    layout.button_autorec.set_callback(|widget| {
        send_command(Command::Recorder(RecorderCommand::AutoRec(widget.value())));
    });
    set_id(&mut layout.button_allinput, "recorder_visual_all_input");
    layout.button_allinput.set_callback(|widget| {
        send_command(Command::Recorder(RecorderCommand::AllInput(widget.value())));
    });
    set_id(&mut layout.stereoinmap, "recorder_stereo_input_mapping");
    layout.stereoinmap.activate();
    layout.stereoinmap.set_callback(|choice| {
        let Some(routing) = InputRoutingPreset::from_ui_index(choice.value()) else {
            return;
        };
        send_command(Command::Recorder(RecorderCommand::Route(routing)));
    });
    set_id(&mut layout.button_peakmode, "recorder_button_peakmode");
    layout
        .button_peakmode
        .set_callback(|_| send_command(Command::Recorder(RecorderCommand::PeakMode)));
    set_id(&mut layout.button_peakclear, "recorder_button_peakclear");
    layout
        .button_peakclear
        .set_callback(|_| send_command(Command::Recorder(RecorderCommand::PeakClear)));
    set_id(&mut layout.locationslider, "recorder_visual_location");
    layout.locationslider.set_callback(|widget| {
        send_command(Command::Recorder(RecorderCommand::Seek(
            widget.value() as u32
        )));
    });
    wire_recorder_i7seg(&mut layout.i7seg0, 0);
    wire_recorder_i7seg(&mut layout.i7seg1, 1);
    wire_recorder_i7seg(&mut layout.i7seg2, 2);
    wire_recorder_i7seg(&mut layout.i7seg3, 3);
    wire_recorder_i7seg(&mut layout.i7seg4, 4);
    wire_recorder_i7seg(&mut layout.i7seg5, 5);
    wire_recorder_i7seg(&mut layout.i7seg6, 6);
    wire_recorder_i7seg(&mut layout.i7seg7, 7);
    wire_recorder_i7seg(&mut layout.i7seg8, 8);
    wire_recorder_i7seg(&mut layout.i7seg9, 9);
    set_id(
        &mut layout.recorder_row_solo_label,
        "recorder_row_solo_label",
    );
    set_id(
        &mut layout.recorder_row_mute_label,
        "recorder_row_mute_label",
    );
    wire_recorder_arm_buttons(layout);
    wire_recorder_solo_mute_buttons(layout);
    wire_recorder_locate_loop(layout);
    add_recorder_scrub(layout);
    add_recorder_track_channels(layout);
    add_recorder_track_info(layout);
    setup_recorder_lcd(layout);
    setup_recorder_freespace(layout);
    add_recorder_arm_controls(layout);
}

fn wire_recorder_locate_loop(layout: &mut fluid_ui::RecorderLayout) {
    set_id(&mut layout.button_locate0, "recorder_visual_locate0");
    set_gif(&mut layout.button_locate0, "button_lrc.gif");
    align_lrc_button(&mut layout.button_locate0, enums::Align::TopLeft);
    layout.button_locate0.set_type(button::ButtonType::Normal);
    layout.button_locate0.handle(|_, event| {
        match event {
            enums::Event::Push => {
                send_command(Command::Recorder(RecorderCommand::Seek(0)));
                set_visual_gif::<button::Button>("recorder_visual_locate0", "button_lrc_dn.gif");
            }
            enums::Event::Released | enums::Event::Leave => {
                set_visual_gif::<button::Button>("recorder_visual_locate0", "button_lrc.gif");
            }
            _ => {}
        }
        false
    });
    set_id(&mut layout.button_loopmode, "recorder_visual_loopmode");
    set_gif(&mut layout.button_loopmode, "button_lrc.gif");
    align_lrc_button(&mut layout.button_loopmode, enums::Align::TopLeft);
    layout.button_loopmode.set_type(button::ButtonType::Normal);
    layout.button_loopmode.handle(|_, event| {
        match event {
            enums::Event::Push => {
                send_command(Command::Recorder(RecorderCommand::LoopToggle));
                set_visual_gif::<button::Button>("recorder_visual_loopmode", "button_lrc_dn.gif");
            }
            enums::Event::Released | enums::Event::Leave => {
                set_visual_gif::<button::Button>("recorder_visual_loopmode", "button_lrc.gif");
            }
            _ => {}
        }
        false
    });
    set_id(&mut layout.button_loopstart, "recorder_visual_loopstart");
    set_gif(&mut layout.button_loopstart, "button_lrc_led.gif");
    align_lrc_button(&mut layout.button_loopstart, enums::Align::Top);
    layout.button_loopstart.set_callback(|_| {
        apply_recorder_locate_point(RecorderLocatePoint::LoopStart);
    });
    set_id(&mut layout.button_loopend, "recorder_visual_loopend");
    set_gif(&mut layout.button_loopend, "button_lrc_led.gif");
    align_lrc_button(&mut layout.button_loopend, enums::Align::TopRight);
    layout.button_loopend.set_callback(|_| {
        apply_recorder_locate_point(RecorderLocatePoint::LoopEnd);
    });
    set_id(&mut layout.button_setlocate, "recorder_visual_setlocate");
    set_gif(&mut layout.button_setlocate, "button_lrc.gif");
    align_lrc_button(&mut layout.button_setlocate, enums::Align::TopLeft);
    layout.button_setlocate.handle(|_, event| match event {
        enums::Event::Push => {
            if app::event_button() == app::MouseButton::Right as i32 {
                let active = recorder::set_locate_mode_active();
                recorder::set_locate_mode(!active);
            } else {
                recorder::set_locate_preview(true);
            }
            true
        }
        enums::Event::Released => {
            if app::event_button() == app::MouseButton::Right as i32 {
                return true;
            }
            recorder::set_locate_click_release();
            true
        }
        _ => false,
    });
    set_id(&mut layout.button_rehearse, "recorder_visual_rehearse");
    set_gif(&mut layout.button_rehearse, "button_lrc.gif");
    align_lrc_button(&mut layout.button_rehearse, enums::Align::TopLeft);
    layout.button_rehearse.set_type(button::ButtonType::Normal);
    layout.button_rehearse.handle(|_, event| {
        match event {
            enums::Event::Push => {
                send_command(Command::Recorder(RecorderCommand::RehearseToggle));
                set_visual_gif::<button::Button>("recorder_visual_rehearse", "button_lrc_dn.gif");
            }
            enums::Event::Released | enums::Event::Leave => {
                set_visual_gif::<button::Button>("recorder_visual_rehearse", "button_lrc.gif");
            }
            _ => {}
        }
        false
    });
    set_id(&mut layout.rehearseled, "recorder_visual_rehearseled");
    layout.rehearseled.hide();
    set_id(&mut layout.autoanythingled, "recorder_visual_auto_anything");
    layout.autoanythingled.hide();
    set_id(&mut layout.autoplayled, "recorder_visual_auto_play");
    layout.autoplayled.hide();
    set_id(&mut layout.autortnled, "recorder_visual_auto_return");
    layout.autortnled.hide();
    set_id(&mut layout.autorecled, "recorder_visual_auto_rec_led");
    layout.autorecled.hide();
    set_id(&mut layout.button_punchin, "recorder_visual_punchin");
    set_gif(&mut layout.button_punchin, "button_lrc_led.gif");
    align_lrc_button(&mut layout.button_punchin, enums::Align::Top);
    layout.button_punchin.set_callback(|_| {
        apply_recorder_locate_point(RecorderLocatePoint::PunchIn);
    });
    set_id(&mut layout.button_punchout, "recorder_visual_punchout");
    set_gif(&mut layout.button_punchout, "button_lrc_led.gif");
    align_lrc_button(&mut layout.button_punchout, enums::Align::TopRight);
    layout.button_punchout.set_callback(|_| {
        apply_recorder_locate_point(RecorderLocatePoint::PunchOut);
    });
}

fn add_recorder_scrub(layout: &mut fluid_ui::RecorderLayout) {
    layout.recordergroup.begin();
    let mut scrub = valuator::Roller::default()
        .with_pos(310, 390)
        .with_size(110, 20)
        .with_label("Drag to Jog");
    scrub.set_id("recorder_visual_scrub");
    scrub.set_type(valuator::SliderType::Horizontal);
    scrub.set_label_size(12);
    scrub.set_align(enums::Align::Top);
    scrub.set_bounds(-1.0, 1.0);
    scrub.set_step(2.0, 1);
    scrub.set_value(0.0);
    scrub.handle(|_, event| {
        if let Some(delta) = jog_event_delta(event, app::event_x()) {
            send_command(Command::Recorder(RecorderCommand::Jog(delta)));
        }
        true
    });
    layout.recordergroup.end();
}

fn add_recorder_track_channels(layout: &mut fluid_ui::RecorderLayout) {
    layout.channelcanvas.begin();
    macro_rules! add_channel {
        ($(($group:expr, $index:expr)),+ $(,)?) => {
            $(add_recorder_track_channel($group, $index);)+
        };
    }
    add_channel!(
        (&mut layout.tc1, 1),
        (&mut layout.tc2, 2),
        (&mut layout.tc3, 3),
        (&mut layout.tc4, 4),
        (&mut layout.tc5, 5),
        (&mut layout.tc6, 6),
        (&mut layout.tc7, 7),
        (&mut layout.tc8, 8),
        (&mut layout.tc9, 9),
        (&mut layout.tc10, 10),
        (&mut layout.tc11, 11),
        (&mut layout.tc12, 12),
        (&mut layout.tc13, 13),
        (&mut layout.tc14, 14),
        (&mut layout.tc15, 15),
        (&mut layout.tc16, 16),
        (&mut layout.tc17, 17),
        (&mut layout.tc18, 18),
        (&mut layout.tc19, 19),
        (&mut layout.tc20, 20),
        (&mut layout.tc21, 21),
        (&mut layout.tc22, 22),
        (&mut layout.tc23, 23),
        (&mut layout.tc24, 24),
    );
    layout.channelcanvas.end();
}

fn channel_button_x(number: usize) -> i32 {
    let coloff = ((number - ((number - 1) % 8)) - 1) / 8;
    8 + 15 * coloff as i32 + 15 + ((number - 1) as i32) * 23
}

fn add_recorder_track_info(layout: &mut fluid_ui::RecorderLayout) {
    layout.channelcanvas.begin();
    add_recorder_track_info_group(&mut layout.trackinfo1, 1, 202);
    add_recorder_track_info_group(&mut layout.trackinfo2, 2, 401);
    layout.channelcanvas.end();
}

fn add_recorder_track_info_group(group: &mut group::Group, slot: usize, x: i32) {
    group.set_id(&format!("recorder_visual_trackinfo_{slot:02}"));
    group.set_pos(x, 25);
    group.set_size(22, 120);
    let scale = [
        ("-60", 76, 6, 12, 3),
        ("-48", 68, 6, 12, 3),
        ("-36", 60, 6, 12, 3),
        ("-24", 52, 6, 12, 3),
        ("-15", 44, 1, 12, 3),
        ("-9", 36, 6, 12, 3),
        ("-6", 28, 93, 12, 3),
        ("-3", 20, 93, 12, 3),
        ("-1", 12, 93, 12, 3),
        ("CLIP", 4, 1, 22, 0),
    ];
    for (index, (label, y, color, width, label_x)) in scale.iter().enumerate() {
        let mut frame = frame::Frame::default()
            .with_pos(x + *label_x, 25 + *y)
            .with_size(*width, 6);
        frame.set_id(&format!(
            "recorder_visual_trackinfo_{slot:02}_db{}",
            index + 1
        ));
        frame.set_frame(enums::FrameType::FlatBox);
        frame.set_color(enums::Color::Black);
        frame.set_label(label);
        frame.set_label_font(enums::Font::HelveticaBold);
        frame.set_label_size(if *label == "CLIP" { 8 } else { 9 });
        frame.set_label_color(enums::Color::from_rgbi(*color));
        frame.set_align(enums::Align::Center | enums::Align::Inside);
    }
    for (suffix, label, y, color) in [("rec", "REC", 96, 1), ("inp", "INP", 104, 6)] {
        let mut frame = frame::Frame::default()
            .with_pos(x + 3, 25 + y)
            .with_size(12, 6);
        frame.set_id(&format!("recorder_visual_trackinfo_{slot:02}_{suffix}"));
        frame.set_frame(enums::FrameType::FlatBox);
        frame.set_color(enums::Color::Black);
        frame.set_label(label);
        frame.set_label_font(enums::Font::HelveticaBold);
        frame.set_label_size(9);
        frame.set_label_color(enums::Color::from_rgbi(color));
        frame.set_align(enums::Align::Center | enums::Align::Inside);
    }
}

fn recorder_track_x(number: usize) -> i32 {
    let coloff = ((number - ((number - 1) % 8)) - 1) / 8;
    16 + 15 * coloff as i32 + ((number - 1) as i32) * 23
}

pub(crate) fn recorder_track_selection_geometry(number: usize) -> (i32, i32, i32, i32) {
    (recorder_track_x(number) + 6, 24, 20, 122)
}

fn draw_track_selection(widget: &mut frame::Frame, selected: bool) {
    if !selected {
        return;
    }
    fltk::draw::set_draw_color(enums::Color::Cyan);
    fltk::draw::draw_rounded_rect(widget.x(), widget.y(), widget.w(), widget.h(), 3);
}

fn add_recorder_track_channel(channel: &mut group::Group, number: usize) {
    let x = recorder_track_x(number);
    channel.set_id(&format!("recorder_visual_track_group_{number:02}"));
    channel.set_pos(x, 25);
    let mut led_group = group::Group::default()
        .with_pos(x + 9, 25)
        .with_size(16, 120);
    led_group.set_id(&format!("recorder_visual_led_group_{number:02}"));
    led_group.set_frame(enums::FrameType::FlatBox);
    led_group.set_color(enums::Color::Black);
    led_group.end();
    let mut tracknum = frame::Frame::default()
        .with_pos(x + 10, 25 + 76)
        .with_size(12, 6);
    tracknum.set_id(&format!("recorder_visual_tracknum_{number:02}"));
    tracknum.set_frame(enums::FrameType::FlatBox);
    tracknum.set_color(enums::Color::Black);
    tracknum.set_label(&number.to_string());
    tracknum.set_label_font(enums::Font::HelveticaBold);
    tracknum.set_label_size(10);
    tracknum.set_label_color(enums::Color::from_rgbi(6));
    tracknum.set_align(enums::Align::Bottom);
    for index in 0..10usize {
        let color = match index {
            0..=5 => 6,
            6..=8 => 93,
            _ => 1,
        };
        let mut led = frame::Frame::default()
            .with_pos(x + 10, 25 + 76 - (index as i32) * 8)
            .with_size(12, 6);
        led.set_id(&format!(
            "recorder_visual_meter_{number:02}_led{}",
            index + 1
        ));
        led.set_frame(enums::FrameType::FlatBox);
        led.set_color(enums::Color::from_rgbi(color));
        led.hide();
    }
    let mut recled = frame::Frame::default()
        .with_pos(x + 10, 25 + 96)
        .with_size(12, 6);
    recled.set_id(&format!("recorder_visual_recled_{number:02}"));
    recled.set_frame(enums::FrameType::FlatBox);
    recled.set_color(enums::Color::from_rgbi(1));
    recled.hide();
    let mut inputled = frame::Frame::default()
        .with_pos(x + 10, 25 + 104)
        .with_size(12, 6);
    inputled.set_id(&format!("recorder_visual_inputled_{number:02}"));
    inputled.set_frame(enums::FrameType::FlatBox);
    inputled.set_color(enums::Color::from_rgbi(6));
    inputled.hide();
    let (selection_x, selection_y, selection_w, selection_h) =
        recorder_track_selection_geometry(number);
    let mut selection = frame::Frame::default()
        .with_pos(selection_x, selection_y)
        .with_size(selection_w, selection_h);
    let selection_id = format!("recorder_visual_track_selection_{number:02}");
    set_id(&mut selection, &selection_id);
    selection.set_frame(enums::FrameType::NoBox);
    selection.set_tooltip(&format!("Select track {number}"));
    set_track_selection_visual(&selection_id, false);
    {
        let selection_id = selection_id.clone();
        selection.handle(move |_, event| {
            if event == enums::Event::Push {
                send_command(Command::Recorder(RecorderCommand::TrackSelectToggle(
                    number as u32,
                )));
                return true;
            }
            false
        });
        selection.draw(move |widget| {
            draw_track_selection(widget, track_selected_cached(&selection_id));
        });
    }
}

fn setup_recorder_freespace(layout: &mut fluid_ui::RecorderLayout) {
    set_id(&mut layout.freespace1, "recorder_visual_freespace1");
    set_gif(&mut layout.freespace1, SMALL_SEG_DASH_GIF);
    layout
        .freespace1
        .set_pos(layout.freespace1.x() - 2, layout.freespace1.y());
    set_id(&mut layout.freespace2, "recorder_visual_freespace2");
    set_gif(&mut layout.freespace2, SMALL_SEG_DASH_GIF);
    set_id(&mut layout.freespace_dot, "recorder_visual_freespace_dot");
    set_id(&mut layout.freespace_h, "recorder_visual_freespace_h");
    set_id(&mut layout.freespace_m, "recorder_visual_freespace_m");
    layout.freespace_dot.draw(|widget| {
        fltk::draw::set_draw_color(enums::Color::from_rgbi(6));
        fltk::draw::draw_pie(
            widget.x() + widget.w() - 9,
            widget.y() + widget.h() - 3,
            4,
            4,
            0.0,
            360.0,
        );
    });
    layout.freespace_dot.hide();
    layout.freespace_h.hide();
    layout.freespace_m.hide();
    // Locate-point display (not implemented yet): two small seven-segment
    // digits at the bottom right of the recorder display.
    // setup_recorder_locate_segments(layout);
}

fn setup_recorder_lcd(layout: &mut fluid_ui::RecorderLayout) {
    macro_rules! cell {
        ($($field:ident, $line:expr, $idx:expr);+ $(;)?) => {
            $(
                set_id(&mut layout.$field, &format!("recorder_visual_lcd_l{}c{:x}", $line, $idx));
                set_gif(&mut layout.$field, "HD24_matrix_32.gif");
            )+
        };
    }
    cell!(
        l1c0, 1, 0; l1c1, 1, 1; l1c2, 1, 2; l1c3, 1, 3;
        l1c4, 1, 4; l1c5, 1, 5; l1c6, 1, 6; l1c7, 1, 7;
        l1c8, 1, 8; l1c9, 1, 9; l1ca, 1, 10; l1cb, 1, 11;
        l1cc, 1, 12; l1cd, 1, 13; l1ce, 1, 14; l1cf, 1, 15;
        l2c0, 2, 0; l2c1, 2, 1; l2c2, 2, 2; l2c3, 2, 3;
        l2c4, 2, 4; l2c5, 2, 5; l2c6, 2, 6; l2c7, 2, 7;
        l2c8, 2, 8; l2c9, 2, 9; l2ca, 2, 10; l2cb, 2, 11;
        l2cc, 2, 12; l2cd, 2, 13; l2ce, 2, 14; l2cf, 2, 15;
    );
    for (field, id) in [
        (&mut layout.ho1, "recorder_visual_ho1"),
        (&mut layout.ho2, "recorder_visual_ho2"),
        (&mut layout.mi1, "recorder_visual_mi1"),
        (&mut layout.mi2, "recorder_visual_mi2"),
        (&mut layout.se1, "recorder_visual_se1"),
        (&mut layout.se2, "recorder_visual_se2"),
        (&mut layout.fr1, "recorder_visual_fr1"),
        (&mut layout.fr2, "recorder_visual_fr2"),
    ] {
        set_id(field, id);
        set_gif(field, SEG_DASH_GIF);
    }
    layout.l2cc.handle(|_, event| {
        if event != enums::Event::Push {
            return false;
        }
        let showing_message =
            lcd_state().countdown > 0 || MOUNT_PROGRESS_ACTIVE.load(Ordering::Relaxed);
        if showing_message {
            return true;
        }
        super::toggle_song_write_protection_from_display();
        true
    });
}

pub fn lcd_gif_name(code: u8) -> String {
    match code {
        1 => "HD24_matrix_writeprotected.gif".to_owned(),
        2 => "HD24_matrix_writeenabled.gif".to_owned(),
        3 => "HD24_matrix_arrowleft.gif".to_owned(),
        4 => "HD24_matrix_arrowright.gif".to_owned(),
        _ => format!("HD24_matrix_{code}.gif"),
    }
}

const LCD_TICK_COUNT: u32 = 30;
const LCD_PEAK_MESSAGES: [&str; 3] = [
    "       No          Peak Hold    ",
    "   Momentary       Peak Hold    ",
    "   Continuous      Peak Hold    ",
];

struct LcdState {
    saved: [u8; 32],
    countdown: u32,
}

impl Default for LcdState {
    fn default() -> Self {
        Self {
            saved: [b' '; 32],
            countdown: 0,
        }
    }
}

fn lcd_state() -> MutexGuard<'static, LcdState> {
    static STATE: OnceLock<Mutex<LcdState>> = OnceLock::new();
    let mutex = STATE.get_or_init(|| Mutex::new(LcdState::default()));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn lcd_write_raw(line: usize, bytes: &[u8], save: bool) {
    let raw_line = line.saturating_sub(1);
    let max = if raw_line == 0 { 32 } else { 16 };
    let mut state = lcd_state();
    let mut target_line = raw_line;
    for index in 0..max {
        let code = bytes.get(index).copied().unwrap_or(b' ');
        if index == 16 {
            target_line += 1;
        }
        let column = index % 16;
        let id = format!("recorder_visual_lcd_l{}c{column:x}", target_line + 1);
        set_visual_gif::<frame::Frame>(&id, &lcd_gif_name(code));
        if save {
            state.saved[column + 16 * target_line] = code;
        }
    }
}

fn lcd_write(line: usize, text: &str) {
    lcd_write_raw(line, text.as_bytes(), true);
}

fn lcd_write_song_info() {
    if !super::drive_mounted() {
        lcd_write(1, " No Disk Drive  ");
        lcd_write(2, "   Selected     ");
        lcd_state().countdown = 0;
        return;
    }
    let (id, name, tracks, write_protected, present) = recorder::lcd_song_info();
    if !present {
        lcd_write(1, "    No Song     ");
        lcd_write(2, "    Selected    ");
    } else {
        lcd_write(1, &recorder::lcd_song_line1(id, &name));
        lcd_write(
            2,
            &recorder::lcd_status_line2(&recorder::song_timecode(), write_protected, tracks),
        );
    }
    lcd_state().countdown = 0;
}

pub fn lcd_cancel_timed() {
    lcd_state().countdown = 0;
}

fn lcd_restore() {
    let saved = lcd_state().saved;
    lcd_write_raw(0, &saved, false);
    lcd_state().countdown = 0;
}

pub fn lcd_show_timed(message: &str) {
    lcd_write_raw(0, message.as_bytes(), false);
    lcd_state().countdown = LCD_TICK_COUNT;
}

pub fn lcd_show_peak_mode(mode: PeakMode) {
    if let Some(message) = LCD_PEAK_MESSAGES.get(mode.index() as usize) {
        lcd_show_timed(message);
    }
}

pub fn lcd_show_set_locate_hint() {
    lcd_show_timed("  Right click       to hold     ");
}

pub fn lcd_show_no_tracks_armed() {
    lcd_show_timed("No Tracks Armed ");
}

pub fn lcd_show_no_track_selected() {
    lcd_show_timed("    No Track        Selected    ");
}

pub fn lcd_show_punch_range_error() {
    lcd_show_timed("Error: PunchIn  > PunchOut      ");
}

pub fn lcd_show_loop_range_error() {
    lcd_show_timed("Error: LoopStart> LoopEnd       ");
}

pub fn lcd_show_drive_too_slow() {
    lcd_show_timed(" HD Is Too Slow                 ");
}

pub(crate) const LCD_PROGRESS_CELLS: usize = 10;

static MOUNT_PROGRESS_ACTIVE: AtomicBool = AtomicBool::new(false);

fn lcd_line16(text: &str) -> [u8; 16] {
    let mut line = [b' '; 16];
    for (destination, source) in line.iter_mut().zip(text.bytes()) {
        *destination = source;
    }
    line
}

pub(crate) fn lcd_progress_gif(pixels: u8) -> String {
    if pixels == 0 {
        "HD24_matrix_32.gif".to_owned()
    } else {
        format!("HD24_matrix_progress_{}.gif", pixels.min(5))
    }
}

pub(crate) fn lcd_progress_bar(percent: u8) -> ([u8; LCD_PROGRESS_CELLS], String) {
    let percent = percent.min(100);
    let mut cells = [0u8; LCD_PROGRESS_CELLS];
    for (index, cell) in cells.iter_mut().enumerate() {
        let start = i16::try_from(index).unwrap_or(0) * 10;
        let remaining = (i16::from(percent) - start).clamp(0, 10);
        *cell = u8::try_from(remaining / 2).unwrap_or(5);
    }
    let text = format!("({percent}%)");
    (cells, format!("{text:>6}"))
}

pub fn lcd_show_mount_progress(label: &str, percent: u8) {
    MOUNT_PROGRESS_ACTIVE.store(true, Ordering::Relaxed);
    dash_7seg_chars();
    let (cells, text) = lcd_progress_bar(percent);
    lcd_write_raw(1, &lcd_line16(label), false);
    for (column, pixels) in cells.iter().copied().enumerate() {
        let id = format!("recorder_visual_lcd_l2c{column:x}");
        set_visual_gif::<frame::Frame>(&id, &lcd_progress_gif(pixels));
    }
    for (offset, code) in text.bytes().enumerate() {
        let id = format!("recorder_visual_lcd_l2c{:x}", LCD_PROGRESS_CELLS + offset);
        set_visual_gif::<frame::Frame>(&id, &lcd_gif_name(code));
    }
}

pub fn lcd_restore_song_info() {
    MOUNT_PROGRESS_ACTIVE.store(false, Ordering::Relaxed);
    sync_timecode_segments();
    sync_recorder_freespace();
    lcd_write_song_info();
}

fn recorder_tab_active() -> bool {
    app::widget_from_id::<group::Tabs>("main_tabs")
        .and_then(|tabs| tabs.value())
        .is_some_and(|widget| widget.label() == "Recorder" && widget.visible())
}

fn lcd_tick() {
    if MOUNT_PROGRESS_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    if !recorder_tab_active() {
        return;
    }
    let remaining = {
        let mut state = lcd_state();
        if state.countdown == 0 {
            return;
        }
        state.countdown -= 1;
        state.countdown
    };
    if remaining == 0 {
        lcd_restore();
    }
}

fn sync_recorder_freespace() {
    if MOUNT_PROGRESS_ACTIVE.load(Ordering::Relaxed) || !recorder::song_present() {
        return;
    }
    let Some(catalog) = super::stored_catalog() else {
        return;
    };
    let state = recorder::state();
    let tracks = if state.logical_channels == 0 {
        24
    } else {
        state.logical_channels as u32
    };
    let rate = state.sample_rate.max(1);
    let free_bytes = catalog
        .free_bytes()
        .saturating_sub(super::recording_free_bytes_used());
    let display = freespace::FreeSpaceDisplay::from_free_bytes(free_bytes, rate, tracks);
    for (id, digit) in FREESPACE_SEGMENT_IDS
        .into_iter()
        .zip([display.left, display.right])
    {
        set_recorder_visual_gif(id, &format!("7seg_small_{digit}.gif"));
    }
    set_led_visible("recorder_visual_freespace_dot", display.decimal_point);
    let hours = display.unit == freespace::FreeSpaceUnit::Hours;
    set_led_visible("recorder_visual_freespace_h", hours);
    set_led_visible("recorder_visual_freespace_m", !hours);
}

fn sync_timecode_segments() {
    if MOUNT_PROGRESS_ACTIVE.load(Ordering::Relaxed) || !recorder::song_present() {
        dash_7seg_chars();
        return;
    }
    let timecode = recorder::timecode();
    let digits: Vec<char> = timecode.chars().filter(char::is_ascii_digit).collect();
    for (id, digit) in TIMECODE_SEGMENT_IDS {
        let value = digits.get(digit).copied().unwrap_or('0');
        set_recorder_visual_gif(id, &format!("7seg_{value}.gif"));
    }
}

fn sync_recorder_lcd() {
    sync_timecode_segments();
    if MOUNT_PROGRESS_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    if lcd_state().countdown > 0 {
        return;
    }
    lcd_write_song_info();
}

pub fn vu_led_count(peak: f32) -> usize {
    const LIMITS: [f32; 10] = [
        0.001,
        0.0039810717,
        0.015848932,
        0.06309573,
        0.17782794,
        0.3548134,
        0.5011872,
        0.7079458,
        0.89125094,
        1.0,
    ];
    LIMITS.iter().filter(|limit| peak >= **limit).count()
}

pub fn sync_recorder_meters(peaks: &[f32]) {
    let levels: Vec<usize> = (0..MAX_TRACKS)
        .map(|index| {
            let peak = peaks.get(index).copied().unwrap_or(0.0).clamp(0.0, 1.0);
            vu_led_count(peak)
        })
        .collect();
    let displays = recorder::apply_peak_holds(&levels);
    for (index, display) in displays.iter().enumerate() {
        for led in 1..=10usize {
            let visible = led <= display.level || led == display.peak;
            set_led_visible(
                &format!("recorder_visual_meter_{:02}_led{}", index + 1, led),
                visible,
            );
        }
    }
    redraw_track_selections();
}

pub fn copy_track_led_color(peak: f32) -> enums::Color {
    if peak > 0.9 {
        enums::Color::by_index(1)
    } else if peak > 0.7 {
        enums::Color::by_index(3)
    } else if peak > 0.01 {
        enums::Color::by_index(2)
    } else {
        enums::Color::by_index(52)
    }
}

pub fn sync_copy_track_leds(peaks: &[f32]) {
    for index in 0..MAX_TRACKS {
        let peak = peaks.get(index).copied().unwrap_or(0.0);
        let color = copy_track_led_color(peak);
        let Some(mut led) =
            app::widget_from_id::<frame::Frame>(&format!("copy_track_led_{:02}", index + 1))
        else {
            continue;
        };
        if led.color() == color {
            continue;
        }
        led.set_color(color);
        led.redraw();
    }
}

fn wire_recorder_i7seg(widget: &mut frame::Frame, digit: u8) {
    set_id(widget, &format!("recorder_visual_i7seg_{digit}"));
    set_gif(widget, &format!("7seg_{digit}.gif"));
}

fn wire_recorder_arm_buttons(layout: &mut fluid_ui::RecorderLayout) {
    macro_rules! wire_arm {
        ($(($widget:expr, $index:expr)),+ $(,)?) => {
            $(
                set_id($widget, &format!("recorder_arm_source_{:02}", $index + 1));
                $widget.hide();
            )+
        };
    }
    wire_arm!(
        (&mut layout.arm1, 0),
        (&mut layout.arm2, 1),
        (&mut layout.arm3, 2),
        (&mut layout.arm4, 3),
        (&mut layout.arm5, 4),
        (&mut layout.arm6, 5),
        (&mut layout.arm7, 6),
        (&mut layout.arm8, 7),
        (&mut layout.arm9, 8),
        (&mut layout.arm10, 9),
        (&mut layout.arm11, 10),
        (&mut layout.arm12, 11),
        (&mut layout.arm13, 12),
        (&mut layout.arm14, 13),
        (&mut layout.arm15, 14),
        (&mut layout.arm16, 15),
        (&mut layout.arm17, 16),
        (&mut layout.arm18, 17),
        (&mut layout.arm19, 18),
        (&mut layout.arm20, 19),
        (&mut layout.arm21, 20),
        (&mut layout.arm22, 21),
        (&mut layout.arm23, 22),
        (&mut layout.arm24, 23),
    );
    set_id(&mut layout.arm_unarm_all, "recorder_visual_arm_all");
    layout.arm_unarm_all.set_callback(|_| {
        let arm = !recorder::all_channels_armed();
        send_command(Command::Recorder(RecorderCommand::ArmAll(arm)));
    });
}

fn cancel_arm_press(
    press: &Arc<Mutex<Option<ArmPress>>>,
    widget: &mut button::Button,
) -> Option<ArmPress> {
    let state = match press.lock() {
        Ok(mut press) => press.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    };
    if let Some(state) = &state
        && let Some(handle) = state.timeout
    {
        app::remove_timeout3(handle as app::TimeoutHandle);
    }
    widget.set_value(false);
    widget.redraw();
    state
}

fn schedule_arm_hold(press: &Arc<Mutex<Option<ArmPress>>>, widget: &button::Button, track: u32) {
    let mut held = widget.clone();
    let timeout_press = press.clone();
    let handle = app::add_timeout3(LONG_CLICK_DURATION.as_secs_f64(), move |_| {
        let should_fire = {
            let mut press = match timeout_press.lock() {
                Ok(press) => press,
                Err(poisoned) => poisoned.into_inner(),
            };
            match press.as_mut() {
                Some(state) if !state.fired => {
                    state.fired = true;
                    state.timeout = None;
                    true
                }
                _ => false,
            }
        };
        if should_fire {
            held.set_value(false);
            held.redraw();
            send_command(arm_hold_command(track));
        }
    });
    let mut press = match press.lock() {
        Ok(press) => press,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(state) = press.as_mut()
        && !state.fired
    {
        state.timeout = Some(handle as usize);
    }
}

struct SlipPress {
    timeout: Option<usize>,
}

fn cancel_slip_hold(press: &Arc<Mutex<Option<SlipPress>>>) {
    let state = match press.lock() {
        Ok(mut press) => press.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    };
    if let Some(state) = state
        && let Some(handle) = state.timeout
    {
        app::remove_timeout3(handle as app::TimeoutHandle);
    }
}

fn wire_track_slip_step_button(button: &mut button::Button, direction: i32) {
    let press = Arc::new(Mutex::new(None::<SlipPress>));
    let hold_press = press.clone();
    button.handle(move |widget, event| match event {
        enums::Event::Push => {
            cancel_slip_hold(&hold_press);
            super::step_selected_track_slip(direction);
            let timeout_press = hold_press.clone();
            let handle = app::add_timeout3(TRACK_SLIP_HOLD_INTERVAL.as_secs_f64(), move |handle| {
                super::step_selected_track_slip(direction);
                app::repeat_timeout3(TRACK_SLIP_HOLD_INTERVAL.as_secs_f64(), handle);
            });
            let mut state = match timeout_press.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            *state = Some(SlipPress {
                timeout: Some(handle as usize),
            });
            true
        }
        enums::Event::Released | enums::Event::Leave => {
            cancel_slip_hold(&hold_press);
            widget.set_value(false);
            widget.redraw();
            true
        }
        _ => false,
    });
}

fn add_recorder_arm_controls(layout: &mut fluid_ui::RecorderLayout) {
    layout.recordergroup.begin();
    for index in 0..MAX_TRACKS {
        let track = index + 1;
        let id = format!("recorder_visual_arm_{track:02}");
        let mut arm = button::Button::new(channel_button_x(track), 155, 20, 15, None);
        set_id(&mut arm, &id);
        set_visual_gif::<button::Button>(&id, "button_small.gif");
        set_visual_button(&id, false);
        arm.set_tooltip("Arm track");
        let press = Arc::new(Mutex::new(None::<ArmPress>));
        let press_for_widget = press.clone();
        arm.handle(move |widget, event| match event {
            enums::Event::Push => {
                cancel_arm_press(&press_for_widget, widget);
                let mut state = match press_for_widget.lock() {
                    Ok(state) => state,
                    Err(poisoned) => poisoned.into_inner(),
                };
                *state = Some(ArmPress {
                    timeout: None,
                    fired: false,
                });
                drop(state);
                schedule_arm_hold(&press_for_widget, widget, track as u32);
                true
            }
            enums::Event::Released => {
                let state = cancel_arm_press(&press_for_widget, widget);
                if let Some(state) = state
                    && !state.fired
                {
                    send_command(arm_click_command(track as u32, Duration::ZERO));
                }
                true
            }
            enums::Event::Leave => {
                cancel_arm_press(&press_for_widget, widget);
                true
            }
            _ => false,
        });
    }
    layout.recordergroup.end();
}

fn wire_recorder_solo_mute_buttons(layout: &mut fluid_ui::RecorderLayout) {
    macro_rules! wire_solo_mute {
        ($(($solo:expr, $mute:expr, $index:expr)),+ $(,)?) => {
            $(
                let solo_id = format!("recorder_visual_solo_{:02}", $index + 1);
                set_id($solo, &solo_id);
                $solo.set_type(button::ButtonType::Toggle);
                set_toggle_gif::<button::Button>(
                    &solo_id,
                    "button_solo.gif",
                    "button_solo_dn.gif",
                    false,
                );
                set_visual_button(&solo_id, false);
                $solo.set_pos(channel_button_x($index + 1), 175);
                $solo.set_size(20, 15);
                $solo.set_callback(move |widget| {
                    let _ = mixer::set_solo($index, widget.value());
                });
                let mute_id = format!("recorder_visual_mute_{:02}", $index + 1);
                set_id($mute, &mute_id);
                $mute.set_type(button::ButtonType::Toggle);
                set_toggle_gif::<button::Button>(
                    &mute_id,
                    "button_mute.gif",
                    "button_mute_dn.gif",
                    false,
                );
                set_visual_button(&mute_id, false);
                $mute.set_pos(channel_button_x($index + 1), 192);
                $mute.set_size(20, 15);
                $mute.set_callback(move |widget| {
                    let _ = mixer::set_mute($index, widget.value());
                });
            )+
        };
    }
    wire_solo_mute!(
        (&mut layout.solo1, &mut layout.mute1, 0),
        (&mut layout.solo2, &mut layout.mute2, 1),
        (&mut layout.solo3, &mut layout.mute3, 2),
        (&mut layout.solo4, &mut layout.mute4, 3),
        (&mut layout.solo5, &mut layout.mute5, 4),
        (&mut layout.solo6, &mut layout.mute6, 5),
        (&mut layout.solo7, &mut layout.mute7, 6),
        (&mut layout.solo8, &mut layout.mute8, 7),
        (&mut layout.solo9, &mut layout.mute9, 8),
        (&mut layout.solo10, &mut layout.mute10, 9),
        (&mut layout.solo11, &mut layout.mute11, 10),
        (&mut layout.solo12, &mut layout.mute12, 11),
        (&mut layout.solo13, &mut layout.mute13, 12),
        (&mut layout.solo14, &mut layout.mute14, 13),
        (&mut layout.solo15, &mut layout.mute15, 14),
        (&mut layout.solo16, &mut layout.mute16, 15),
        (&mut layout.solo17, &mut layout.mute17, 16),
        (&mut layout.solo18, &mut layout.mute18, 17),
        (&mut layout.solo19, &mut layout.mute19, 18),
        (&mut layout.solo20, &mut layout.mute20, 19),
        (&mut layout.solo21, &mut layout.mute21, 20),
        (&mut layout.solo22, &mut layout.mute22, 21),
        (&mut layout.solo23, &mut layout.mute23, 22),
        (&mut layout.solo24, &mut layout.mute24, 23),
    );
}

fn add_recorder_bridges(target: &mut group::Group) {
    target.begin();
    for id in ["recorder_song", "recorder_transport", "recorder_position"] {
        let mut widget = output::Output::default().with_pos(0, 0).with_size(1, 1);
        widget.set_id(id);
        widget.hide();
    }
    for id in ["recorder_loop_start", "recorder_loop_end"] {
        let mut widget = input::Input::default().with_pos(0, 0).with_size(1, 1);
        widget.set_id(id);
        widget.set_value("0");
        widget.hide();
    }
    for track in 0..MAX_TRACKS {
        let mut widget = button::CheckButton::default()
            .with_pos(0, 0)
            .with_size(1, 1);
        widget.set_id(&format!("recorder_arm_{track:02}"));
        widget.hide();
        widget.set_callback(move |widget| {
            let _ = recorder::set_arm(track, widget.value());
        });
    }
    target.end();
}

fn setup_mixer_layout(layout: &mut fluid_ui::MixerLayout) {
    for index in 0..layout.mixergroup.children() {
        let Some(mut child) = layout.mixergroup.child(index) else {
            continue;
        };
        if child.frame() == enums::FrameType::BorderBox && child.label().is_empty() {
            child.set_frame(enums::FrameType::NoBox);
        }
    }
    set_id(&mut layout.channelgroup, "mixer_visual_channel_group");
    set_id(&mut layout.eqgroup, "mixer_visual_eq_group");
    set_id(&mut layout.bypass, "mixer_visual_bypass");
    layout.bypass.set_callback(|widget| {
        mixer::set_global_bypass(widget.value());
    });
    for (band, dial) in [
        &mut layout.gain1,
        &mut layout.gain2,
        &mut layout.gain3,
        &mut layout.gain4,
    ]
    .into_iter()
    .enumerate()
    {
        set_id(dial, &format!("mixer_visual_eq_gain_{}", band + 1));
        configure_pdial(dial);
        dial.set_callback(move |widget| {
            let _ = mixer::set_eq_gain(mixer::selected_channel(), band, widget.value() as f32);
        });
    }
    for (band, dial) in [
        &mut layout.freq1,
        &mut layout.freq2,
        &mut layout.freq3,
        &mut layout.freq4,
    ]
    .into_iter()
    .enumerate()
    {
        set_id(dial, &format!("mixer_visual_eq_freq_{}", band + 1));
        configure_pdial(dial);
        dial.set_callback(move |widget| {
            let _ = mixer::set_eq_frequency(mixer::selected_channel(), band, widget.value() as f32);
        });
    }
    for (band, checkbox) in [
        &mut layout.eqon1,
        &mut layout.eqon2,
        &mut layout.eqon3,
        &mut layout.eqon4,
    ]
    .into_iter()
    .enumerate()
    {
        set_id(checkbox, &format!("mixer_visual_eq_band_{}", band + 1));
        checkbox.set_callback(move |widget| {
            let _ = mixer::set_eq_band_enabled(mixer::selected_channel(), band, widget.value());
        });
    }
    for (band, output) in [
        &mut layout.dispgain1,
        &mut layout.dispgain2,
        &mut layout.dispgain3,
        &mut layout.dispgain4,
    ]
    .into_iter()
    .enumerate()
    {
        set_id(output, &format!("mixer_visual_eq_gain_value_{}", band + 1));
    }
    for (band, output) in [
        &mut layout.dispfreq1,
        &mut layout.dispfreq2,
        &mut layout.dispfreq3,
        &mut layout.dispfreq4,
    ]
    .into_iter()
    .enumerate()
    {
        set_id(output, &format!("mixer_visual_eq_freq_value_{}", band + 1));
    }
    set_id(&mut layout.eqon, "mixer_visual_eq_on");
    layout
        .eqon
        .set_callback(|widget| mixer::set_global_eq(widget.value()));
    add_mixer_channel_controls(layout);
    add_mixer_master_controls(&mut layout.fader_master);
}

fn add_mixer_channel_controls(layout: &mut fluid_ui::MixerLayout) {
    macro_rules! add_channel {
        ($(($group:expr, $track:expr)),+ $(,)?) => {
            $(add_mixer_channel($group, $track);)+
        };
    }
    add_channel!(
        (&mut layout.mixerchannel1, 0),
        (&mut layout.mixerchannel2, 1),
        (&mut layout.mixerchannel3, 2),
        (&mut layout.mixerchannel4, 3),
        (&mut layout.mixerchannel5, 4),
        (&mut layout.mixerchannel6, 5),
        (&mut layout.mixerchannel7, 6),
        (&mut layout.mixerchannel8, 7),
        (&mut layout.mixerchannel9, 8),
        (&mut layout.mixerchannel10, 9),
        (&mut layout.mixerchannel11, 10),
        (&mut layout.mixerchannel12, 11),
        (&mut layout.mixerchannel13, 12),
        (&mut layout.mixerchannel14, 13),
        (&mut layout.mixerchannel15, 14),
        (&mut layout.mixerchannel16, 15),
        (&mut layout.mixerchannel17, 16),
        (&mut layout.mixerchannel18, 17),
        (&mut layout.mixerchannel19, 18),
        (&mut layout.mixerchannel20, 19),
        (&mut layout.mixerchannel21, 20),
        (&mut layout.mixerchannel22, 21),
        (&mut layout.mixerchannel23, 22),
        (&mut layout.mixerchannel24, 23),
    );
}

fn begin_mixer_strip(group: &mut group::Group, width: i32) -> group::Group {
    group.begin();
    let strip = group::Group::default().with_pos(0, 0).with_size(width, 235);
    strip.begin();
    strip
}

fn end_mixer_strip(strip: &mut group::Group, group: &mut group::Group) {
    strip.end();
    strip.set_pos(group.x(), group.y());
    group.end();
}

fn add_mixer_channel(channel: &mut group::Group, track: usize) {
    channel.set_pos(
        MIXER_STRIP_X + MIXER_STRIP_PITCH * track as i32,
        channel.y(),
    );
    channel.set_size(MIXER_STRIP_PITCH, channel.h());
    channel.set_frame(enums::FrameType::NoBox);
    let mut strip = begin_mixer_strip(channel, MIXER_STRIP_PITCH);
    let mut select = button::RoundButton::default()
        .with_pos(0, 0)
        .with_size(15, 20);
    select.set_id(&format!("mixer_visual_select_{track:02}"));
    select.set_down_frame(enums::FrameType::RoundDownBox);
    select.set_callback(move |_| {
        let _ = mixer::select_channel(track);
    });
    let mut pan = valuator::Dial::default().with_pos(0, 25).with_size(20, 20);
    pan.set_id(&format!("mixer_visual_pan_{track:02}"));
    pan.set_range(-127.0, 127.0);
    configure_pdial(&mut pan);
    pan.set_callback(move |widget| {
        let _ = mixer::set_pan(track, widget.value() as f32 / 127.0);
    });
    let mut solo = button::Button::default().with_pos(0, 48).with_size(20, 15);
    solo.set_id(&format!("mixer_visual_solo_{track:02}"));
    solo.set_type(button::ButtonType::Toggle);
    solo.set_frame(enums::FrameType::NoBox);
    solo.set_down_frame(enums::FrameType::NoBox);
    solo.set_selection_color(enums::Color::from_rgbi(2));
    solo.clear_visible_focus();
    set_toggle_gif::<button::Button>(
        &format!("mixer_visual_solo_{track:02}"),
        "button_solo.gif",
        "button_solo_dn.gif",
        false,
    );
    solo.set_callback(move |widget| {
        let _ = mixer::set_solo(track, widget.value());
    });
    let mut mute = button::Button::default().with_pos(0, 65).with_size(20, 15);
    mute.set_id(&format!("mixer_visual_mute_{track:02}"));
    mute.set_type(button::ButtonType::Toggle);
    mute.set_frame(enums::FrameType::NoBox);
    mute.set_down_frame(enums::FrameType::NoBox);
    mute.set_selection_color(enums::Color::from_rgbi(1));
    mute.clear_visible_focus();
    set_toggle_gif::<button::Button>(
        &format!("mixer_visual_mute_{track:02}"),
        "button_mute.gif",
        "button_mute_dn.gif",
        false,
    );
    mute.set_callback(move |widget| {
        let _ = mixer::set_mute(track, widget.value());
    });
    let mut tracknum = frame::Frame::default().with_pos(0, 80).with_size(20, 12);
    tracknum.set_id(&format!("mixer_visual_tracknum_{track:02}"));
    tracknum.set_frame(enums::FrameType::FlatBox);
    tracknum.set_color(enums::Color::by_index(53));
    tracknum.set_label(&(track + 1).to_string());
    tracknum.set_label_font(enums::Font::HelveticaBold);
    tracknum.set_label_size(10);
    tracknum.set_label_color(enums::Color::Black);
    tracknum.set_align(enums::Align::Bottom | enums::Align::Inside);
    let mut fader = valuator::Slider::default()
        .with_pos(0, 92)
        .with_size(18, 128);
    fader.set_id(&format!("mixer_visual_fader_{track:02}"));
    configure_fader(&mut fader);
    let mut fader_tracknum = tracknum.clone();
    fader.set_callback(move |widget| {
        let _ = mixer::set_fader(track, widget.value() as f32);
        fader_tracknum.set_damage(true);
    });
    let mut meter = valuator::Slider::default()
        .with_pos(18, 93)
        .with_size(4, 132);
    meter.set_id(&format!("mixer_visual_meter_{track:02}"));
    configure_mixer_meter(&mut meter);
    end_mixer_strip(&mut strip, channel);
}

fn add_mixer_master_controls(group: &mut group::Group) {
    let mut strip = begin_mixer_strip(group, 30);
    for (id, x) in [
        ("mixer_visual_master_meter_left", 2),
        ("mixer_visual_master_meter_right", 24),
    ] {
        let mut meter = valuator::Slider::default()
            .with_pos(x, 92)
            .with_size(4, 132);
        meter.set_id(id);
        configure_mixer_meter(&mut meter);
    }
    let mut fader = valuator::Slider::default()
        .with_pos(6, 92)
        .with_size(18, 128);
    fader.set_id("mixer_visual_master_fader");
    configure_fader(&mut fader);
    fader.set_callback(|widget| {
        mixer::set_master_fader(widget.value() as f32);
    });
    let mut mono = button::Button::default()
        .with_pos(0, 68)
        .with_size(30, 15)
        .with_label("MONO");
    mono.set_id("mixer_visual_mono");
    mono.set_type(button::ButtonType::Toggle);
    mono.set_selection_color(enums::Color::from_rgbi(3));
    mono.set_label_size(8);
    mono.clear_visible_focus();
    mono.set_callback(|widget| {
        mixer::set_mono(widget.value());
    });
    end_mixer_strip(&mut strip, group);
}

fn add_mixer_bridges(target: &mut group::Group) {
    target.begin();
    let mut selected = output::Output::default().with_pos(0, 0).with_size(1, 1);
    selected.set_id("mixer_selected");
    selected.hide();
    let mut master = input::Input::default().with_pos(0, 0).with_size(1, 1);
    master.set_id("mixer_master_fader");
    master.set_value("90");
    master.hide();
    master.set_callback(|widget| {
        if let Ok(value) = widget.value().parse::<f32>() {
            mixer::set_master_fader(value);
        }
    });
    let mut mono = button::CheckButton::default()
        .with_pos(0, 0)
        .with_size(1, 1);
    mono.set_id("mixer_mono");
    mono.hide();
    mono.set_callback(|widget| mixer::set_mono(widget.value()));
    let mut bypass = button::CheckButton::default()
        .with_pos(0, 0)
        .with_size(1, 1);
    bypass.set_id("mixer_bypass");
    bypass.hide();
    bypass.set_value(true);
    bypass.set_callback(|widget| mixer::set_global_bypass(widget.value()));
    for track in 0..MIXER_CHANNELS {
        add_mixer_channel_bridges(track);
    }
    target.end();
}

fn add_mixer_channel_bridges(track: usize) {
    let mut fader = input::Input::default().with_pos(0, 0).with_size(1, 1);
    fader.set_id(&format!("mixer_fader_{track:02}"));
    fader.set_value("90");
    fader.hide();
    fader.set_callback(move |widget| {
        if let Ok(value) = widget.value().parse::<f32>() {
            let _ = mixer::set_fader(track, value);
        }
    });
    let mut pan = input::Input::default().with_pos(0, 0).with_size(1, 1);
    pan.set_id(&format!("mixer_pan_{track:02}"));
    pan.set_value("0");
    pan.hide();
    pan.set_callback(move |widget| {
        if let Ok(value) = widget.value().parse::<f32>() {
            let _ = mixer::set_pan(track, value);
        }
    });
    let mut mute = button::CheckButton::default()
        .with_pos(0, 0)
        .with_size(1, 1);
    mute.set_id(&format!("mixer_mute_{track:02}"));
    mute.hide();
    mute.set_callback(move |widget| {
        let _ = mixer::set_mute(track, widget.value());
    });
    let mut solo = button::CheckButton::default()
        .with_pos(0, 0)
        .with_size(1, 1);
    solo.set_id(&format!("mixer_solo_{track:02}"));
    solo.hide();
    solo.set_callback(move |widget| {
        let _ = mixer::set_solo(track, widget.value());
    });
    let mut bypass = button::CheckButton::default()
        .with_pos(0, 0)
        .with_size(1, 1);
    bypass.set_id(&format!("mixer_channel_bypass_{track:02}"));
    bypass.hide();
    bypass.set_value(false);
    bypass.set_callback(move |widget| {
        let _ = mixer::set_channel_bypass(track, widget.value());
    });
}

fn sync_transport_images(state: &hd24_rust::RecorderState, blink_counter: u32) {
    let held = recorder::held_button();
    let pressed = recorder::pressed_button();
    let scrubbing = state.transport == TransportState::Scrubbing;
    let stopped = state.transport == TransportState::Stopped;
    let play_down = state.transport == TransportState::Playing
        || held == recorder::HeldButton::Play
        || pressed == recorder::HeldButton::Play;
    let play_gif = if play_down {
        "button_play_dn.gif"
    } else if scrubbing {
        "button_play_uplit.gif"
    } else {
        "button_play.gif"
    };
    set_visual_gif::<button::Button>("recorder_visual_play", play_gif);
    set_visual_deimage::<button::Button>("recorder_visual_play", play_gif);
    let auto_rec_capture = state.recording && state.auto_rec;
    let manual_rec_capture = state.recording && !state.auto_rec;
    let auto_rec_ready = state.auto_rec && state.record_ready && !state.recording;
    let rec_held = held == recorder::HeldButton::Record || pressed == recorder::HeldButton::Record;
    let auto_rec_led_lit = auto_rec_ready && blink_counter >= RECORDER_BLINK_ON;
    let rec_button_down = manual_rec_capture || (rec_held && !auto_rec_capture && !auto_rec_ready);
    set_visual_button("recorder_visual_rec", rec_button_down);
    let rec_gif = if manual_rec_capture {
        "button_rec_dn_on.gif"
    } else if auto_rec_capture || auto_rec_led_lit {
        "button_rec_up_on.gif"
    } else if rec_held && !auto_rec_ready {
        "button_rec_dn_off.gif"
    } else {
        "button_rec_up_off.gif"
    };
    set_visual_gif::<button::Button>("recorder_visual_rec", rec_gif);
    set_visual_deimage::<button::Button>("recorder_visual_rec", rec_gif);
    let stop_down = held == recorder::HeldButton::Stop || pressed == recorder::HeldButton::Stop;
    let stop_gif = if stop_down {
        "button_stop_dn.gif"
    } else if stopped {
        "button_stop_uplit.gif"
    } else {
        "button_stop.gif"
    };
    set_visual_gif::<button::Button>("recorder_visual_stop", stop_gif);
    set_visual_deimage::<button::Button>("recorder_visual_stop", stop_gif);
    let rew_down = scrubbing && pressed == recorder::HeldButton::Rewind;
    let ffwd_down = scrubbing && pressed == recorder::HeldButton::FastForward;
    set_visual_gif::<button::Button>(
        "recorder_visual_rew",
        if rew_down {
            "button_rew_dn.gif"
        } else {
            "button_rew.gif"
        },
    );
    set_visual_gif::<button::Button>(
        "recorder_visual_ffwd",
        if ffwd_down {
            "button_ffwd_dn.gif"
        } else {
            "button_ffwd.gif"
        },
    );
}

pub fn tick_recorder_indicators() {
    lcd_tick();
    if recorder::peak_hold_decay_pending() {
        sync_recorder_meters(&[]);
    }
    let blink_counter = next_recorder_blink_counter();
    let state = recorder::state();
    for (index, armed) in state.armed.iter().enumerate() {
        set_led_visible(
            &format!("recorder_visual_recled_{:02}", index + 1),
            armed_rec_led_visible(*armed, &state, blink_counter),
        );
    }
    redraw_track_selections();
}

pub fn sync_recorder() {
    lcd_tick();
    let state = recorder::state();
    let length = state.song_wamples;
    set_visual_value("recorder_visual_location", length as f64);
    if let Some(mut slider) = app::widget_from_id::<valuator::Slider>("recorder_visual_location") {
        slider.set_range(0.0, length.max(1) as f64);
        slider.set_value(state.position_wample as f64);
    }
    let blink_counter = next_recorder_blink_counter();
    sync_transport_images(&state, blink_counter);
    let arm_markers = recorder::arm_range_markers();
    for index in 0..MAX_TRACKS {
        let track = index + 1;
        let armed = state.armed.get(index).copied().unwrap_or(false);
        let arm_gif = match arm_markers {
            Some((start, end)) if index == start || index == end => "button_small_range.gif",
            _ => "button_small.gif",
        };
        set_visual_gif::<button::Button>(&format!("recorder_visual_arm_{track:02}"), arm_gif);
        set_led_visible(
            &format!("recorder_visual_recled_{track:02}"),
            armed_rec_led_visible(armed, &state, blink_counter),
        );
        set_led_visible(
            &format!("recorder_visual_inputled_{track:02}"),
            state.is_track_monitoring_input(index),
        );
        set_track_selection_visual(
            &format!("recorder_visual_track_selection_{track:02}"),
            state.is_track_selected(index),
        );
    }
    set_visual_button("recorder_visual_auto_input", state.auto_input);
    set_visual_button("recorder_visual_auto_rec", state.auto_rec);
    set_led_visible("recorder_visual_rehearseled", state.rehearsal);
    set_led_visible("recorder_visual_auto_rec_led", state.auto_rec);
    set_led_visible("recorder_visual_auto_play", state.auto_play);
    set_led_visible("recorder_visual_auto_return", state.auto_return);
    set_led_visible(
        "recorder_visual_auto_anything",
        state.auto_rec || state.auto_play || state.auto_return,
    );
    set_visual_button("recorder_visual_all_input", state.all_input);
    if let Some(mut choice) = app::widget_from_id::<menu::Choice>("recorder_stereo_input_mapping") {
        let index = state.input_routing.ui_index();
        if choice.value() != index {
            choice.set_value(index);
        }
    }
    super::set_input("recorder_loop_start", &state.loop_start.to_string());
    super::set_input("recorder_loop_end", &state.loop_end.to_string());
    sync_recorder_lcd();
    sync_recorder_freespace();
}

pub fn sync_mixer() {
    let (selected, master_fader, mono, bypass, channels) = mixer::snapshot();
    set_visual_button("mixer_visual_bypass", bypass);
    let mixer_active = !bypass;
    set_visual_group_active("mixer_visual_channel_group", mixer_active);
    set_visual_group_active("mixer_visual_eq_group", mixer_active);
    set_visual_button("mixer_visual_mono", mono);
    set_visual_value("mixer_visual_master_fader", master_fader as f64);
    set_visual_button_of::<button::CheckButton>("mixer_visual_eq_on", mixer::eq_enabled());
    for band in 0..hd24_rust::EQ_BANDS {
        let eq = mixer::eq_band(selected, band).unwrap_or_default();
        let number = band + 1;
        set_visual_value(&format!("mixer_visual_eq_gain_{number}"), eq.gain_db as f64);
        set_visual_output(
            &format!("mixer_visual_eq_gain_value_{number}"),
            &(eq.gain_db as i64).to_string(),
        );
        set_visual_value(
            &format!("mixer_visual_eq_freq_{number}"),
            eq.frequency as f64,
        );
        set_visual_output(
            &format!("mixer_visual_eq_freq_value_{number}"),
            &(eq.frequency as i64).to_string(),
        );
        set_visual_button_of::<button::CheckButton>(
            &format!("mixer_visual_eq_band_{number}"),
            eq.enabled,
        );
    }
    for (index, channel) in channels.iter().enumerate() {
        let track = index;
        set_visual_button_of::<button::RoundButton>(
            &format!("mixer_visual_select_{track:02}"),
            selected == index,
        );
        set_visual_value(
            &format!("mixer_visual_fader_{track:02}"),
            channel.fader as f64,
        );
        set_visual_value(
            &format!("mixer_visual_pan_{track:02}"),
            channel.pan as f64 * 127.0,
        );
        sync_toggle_button(
            &format!("mixer_visual_mute_{track:02}"),
            "button_mute.gif",
            "button_mute_dn.gif",
            channel.mute,
        );
        sync_toggle_button(
            &format!("mixer_visual_solo_{track:02}"),
            "button_solo.gif",
            "button_solo_dn.gif",
            channel.solo,
        );
        sync_toggle_button(
            &format!("recorder_visual_mute_{:02}", track + 1),
            "button_mute.gif",
            "button_mute_dn.gif",
            channel.mute,
        );
        sync_toggle_button(
            &format!("recorder_visual_solo_{:02}", track + 1),
            "button_solo.gif",
            "button_solo_dn.gif",
            channel.solo,
        );
        // Meter values are driven by live playback peaks via sync_mixer_channel_meters.
    }
}

pub fn sync_mixer_master_meters(peaks: [f32; 2]) {
    set_meter_value(
        "mixer_visual_master_meter_left",
        mixer_meter_percent(peaks[0]),
    );
    set_meter_value(
        "mixer_visual_master_meter_right",
        mixer_meter_percent(peaks[1]),
    );
}

pub fn sync_mixer_channel_meters(peaks: &[f32]) {
    for track in 0..MAX_TRACKS {
        let peak = peaks.get(track).copied().unwrap_or(0.0);
        set_meter_value(
            &format!("mixer_visual_meter_{track:02}"),
            mixer_meter_percent(peak),
        );
    }
}

fn set_meter_value(id: &str, value: f64) {
    let Some(mut meter) = app::widget_from_id::<valuator::Slider>(id) else {
        return;
    };
    if (meter.value() - value).abs() <= f64::EPSILON {
        return;
    }
    meter.set_value(value);
    meter.redraw();
}

fn set_visual_group_active(id: &str, active: bool) {
    let Some(mut widget) = app::widget_from_id::<group::Group>(id) else {
        return;
    };
    if active {
        widget.activate();
    }
    if !active {
        widget.deactivate();
    }
}

fn set_visual_value(id: &str, value: f64) {
    if let Some(mut slider) = app::widget_from_id::<valuator::Slider>(id) {
        slider.set_value(value);
    }
    if let Some(mut dial) = app::widget_from_id::<valuator::Dial>(id) {
        dial.set_value(value);
    }
}

fn set_visual_output(id: &str, value: &str) {
    if let Some(mut widget) = app::widget_from_id::<output::Output>(id) {
        widget.set_value(value);
    }
}

fn set_visual_button(id: &str, value: bool) {
    set_visual_button_of::<button::Button>(id, value);
}

pub fn set_all_recorder_leds(visible: bool) {
    for track in 1..=24usize {
        for led in 1..=10usize {
            set_led_visible(
                &format!("recorder_visual_meter_{track:02}_led{led}"),
                visible,
            );
        }
        set_led_visible(&format!("recorder_visual_recled_{track:02}"), visible);
        set_led_visible(&format!("recorder_visual_inputled_{track:02}"), visible);
    }
    set_led_visible("recorder_visual_rehearseled", visible);
    set_led_visible("recorder_visual_auto_rec_led", visible);
    set_led_visible("recorder_visual_auto_play", visible);
    set_led_visible("recorder_visual_auto_return", visible);
    set_led_visible("recorder_visual_auto_anything", visible);
}

fn set_led_visible(id: &str, visible: bool) {
    let mut cache = match visual_led_cache().lock() {
        Ok(cache) => cache,
        Err(poisoned) => poisoned.into_inner(),
    };
    if cache.get(id) == Some(&visible) {
        return;
    }
    let Some(mut led) = app::widget_from_id::<frame::Frame>(id) else {
        return;
    };
    if visible {
        led.show();
    } else {
        led.hide();
    }
    led.redraw();
    cache.insert(id.to_owned(), visible);
}

fn set_track_selection_visual(id: &str, selected: bool) {
    let mut cache = match visual_selection_cache().lock() {
        Ok(cache) => cache,
        Err(poisoned) => poisoned.into_inner(),
    };
    if cache.get(id) == Some(&selected) {
        return;
    }
    if let Some(mut widget) = app::widget_from_id::<frame::Frame>(id) {
        widget.redraw();
        if !selected && let Some(mut parent) = widget.parent() {
            parent.redraw();
        }
    }
    cache.insert(id.to_owned(), selected);
}

fn redraw_track_selections() {
    for track in 0..MAX_TRACKS {
        let id = format!("recorder_visual_track_selection_{:02}", track + 1);
        if track_selected_cached(&id)
            && let Some(mut widget) = app::widget_from_id::<frame::Frame>(&id)
        {
            widget.redraw();
        }
    }
}

fn assign_copy_led_ids(layout: &mut fluid_ui::HD24Layout) {
    macro_rules! assign {
        ($($field:ident => $number:literal),+ $(,)?) => {
            $(set_id(&mut layout.$field, &format!("copy_track_led_{:02}", $number));)+
        };
    }
    assign!(
        led1 => 1,
        led2 => 2,
        led3 => 3,
        led4 => 4,
        led5 => 5,
        led6 => 6,
        led7 => 7,
        led8 => 8,
        led9 => 9,
        led10 => 10,
        led11 => 11,
        led12 => 12,
        led13 => 13,
        led14 => 14,
        led15 => 15,
        led16 => 16,
        led17 => 17,
        led18 => 18,
        led19 => 19,
        led20 => 20,
        led21 => 21,
        led22 => 22,
        led23 => 23,
        led24 => 24,
    );
}

fn assign_ids(layout: &mut fluid_ui::HD24Layout) {
    for (field, id) in DRIVE_IDS {
        match field {
            "drive1button" => set_id(&mut layout.drive1button, id),
            "drive2button" => set_id(&mut layout.drive2button, id),
            "drivename" => set_id(&mut layout.drivename, id),
            "drivesafety_readonly" => set_id(&mut layout.drivesafety_readonly, id),
            "drivesafety_readwrite" => set_id(&mut layout.drivesafety_readwrite, id),
            "fsversion" => set_id(&mut layout.fsversion, id),
            "number_of_projects" => set_id(&mut layout.number_of_projects, id),
            "rename_drive" => set_id(&mut layout.rename_drive, id),
            "freespace" => set_id(&mut layout.freespace, id),
            "atrate" => set_id(&mut layout.atrate, id),
            "attracks" => set_id(&mut layout.attracks, id),
            "catalog" => set_id(&mut layout.catalog, id),
            "delete_driveimage" => set_id(&mut layout.delete_driveimage, id),
            "create_driveimage" => set_id(&mut layout.create_driveimage, id),
            "statusmsg" => set_id(&mut layout.statusmsg, id),
            _ => {}
        }
    }
    for (field, id) in SONG_IDS {
        match field {
            "songname" => set_id(&mut layout.songname, id),
            "number_of_tracks" => set_id(&mut layout.number_of_tracks, id),
            "sample_rate" => {
                set_id(&mut layout.sample_rate, id);
                layout.sample_rate.handle(|_, event| {
                    if event == enums::Event::Push {
                        super::update_song_sample_rate();
                        return true;
                    }
                    false
                });
            }
            "bitdepth" => set_id(&mut layout.bitdepth, id),
            "duration" => set_id(&mut layout.duration, id),
            "rename_song" => set_id(&mut layout.rename_song, id),
            "locatepoints" => set_id(&mut layout.locatepoints, id),
            "button_setlocatepoint" => set_id(&mut layout.button_setlocatepoint, id),
            "button_golocatepoint" => set_id(&mut layout.button_golocatepoint, id),
            "song_track_slip" => set_id(&mut layout.song_track_slip, id),
            "button_edit_track_slip" => set_id(&mut layout.button_edit_track_slip, id),
            "button_track_slip_minus" => set_id(&mut layout.button_track_slip_minus, id),
            "button_track_slip_reset" => set_id(&mut layout.button_track_slip_reset, id),
            "button_track_slip_plus" => set_id(&mut layout.button_track_slip_plus, id),
            "writeprotected" => set_id(&mut layout.writeprotected, id),
            "number_of_songs" => set_id(&mut layout.number_of_songs, id),
            "projectname" => set_id(&mut layout.projectname, id),
            "rename_project" => set_id(&mut layout.rename_project, id),
            "song_messages" => set_id(&mut layout.song_messages, id),
            "delete_project" => set_id(&mut layout.delete_project, id),
            "delete_song" => set_id(&mut layout.delete_song, id),
            "create_project" => set_id(&mut layout.create_project, id),
            "create_song" => set_id(&mut layout.create_song, id),
            _ => {}
        }
    }
    for (field, id) in COPY_IDS {
        match field {
            "tabCopyToPC" => set_id(&mut layout.tabCopyToPC, "copy_tab"),
            "button_invert_tracks" => set_id(&mut layout.button_invert_tracks, id),
            "projectdir" => set_id(&mut layout.projectdir, id),
            "fileformat" => set_id(&mut layout.fileformat, id),
            "autosplit" => set_id(&mut layout.autosplit, id),
            "sizelimit" => set_id(&mut layout.sizelimit, id),
            "customrate" => set_id(&mut layout.customrate, id),
            "ratechoice" => set_id(&mut layout.ratechoice, id),
            "stamprate" => set_id(&mut layout.stamprate, id),
            "sizelimitdropdown" => set_id(&mut layout.sizelimitdropdown, id),
            "transfersource_mixleft" => set_id(&mut layout.transfersource_mixleft, id),
            "transfersource_mixright" => set_id(&mut layout.transfersource_mixright, id),
            "transfersource" => set_id(&mut layout.transfersource, id),
            "button_transfertopc" => set_id(&mut layout.button_transfertopc, id),
            "fromto" => set_id(&mut layout.fromto, id),
            "track01" => set_id(&mut layout.track01, "copy_track_01"),
            "track02" => set_id(&mut layout.track02, "copy_track_02"),
            "track03" => set_id(&mut layout.track03, "copy_track_03"),
            "track04" => set_id(&mut layout.track04, "copy_track_04"),
            "track05" => set_id(&mut layout.track05, "copy_track_05"),
            "track06" => set_id(&mut layout.track06, "copy_track_06"),
            "track07" => set_id(&mut layout.track07, "copy_track_07"),
            "track08" => set_id(&mut layout.track08, "copy_track_08"),
            "track09" => set_id(&mut layout.track09, "copy_track_09"),
            "track10" => set_id(&mut layout.track10, "copy_track_10"),
            "track11" => set_id(&mut layout.track11, "copy_track_11"),
            "track12" => set_id(&mut layout.track12, "copy_track_12"),
            "track13" => set_id(&mut layout.track13, "copy_track_13"),
            "track14" => set_id(&mut layout.track14, "copy_track_14"),
            "track15" => set_id(&mut layout.track15, "copy_track_15"),
            "track16" => set_id(&mut layout.track16, "copy_track_16"),
            "track17" => set_id(&mut layout.track17, "copy_track_17"),
            "track18" => set_id(&mut layout.track18, "copy_track_18"),
            "track19" => set_id(&mut layout.track19, "copy_track_19"),
            "track20" => set_id(&mut layout.track20, "copy_track_20"),
            "track21" => set_id(&mut layout.track21, "copy_track_21"),
            "track22" => set_id(&mut layout.track22, "copy_track_22"),
            "track23" => set_id(&mut layout.track23, "copy_track_23"),
            "track24" => set_id(&mut layout.track24, "copy_track_24"),
            _ => {}
        }
    }
    assign_copy_led_ids(layout);
    assign_to_hd24_ids(layout);
    assign_hd24_to_hd24_ids(layout);
    set_id(&mut layout.tab_hd24_to_hd24, "hd24_to_hd24_tab");
}

fn assign_hd24_to_hd24_ids(layout: &mut fluid_ui::HD24Layout) {
    for (field, id) in HD24_TO_HD24_IDS {
        match field {
            "hd24_to_hd24_source_drive" => set_id(&mut layout.hd24_to_hd24_source_drive, id),
            "hd24_to_hd24_source_project" => set_id(&mut layout.hd24_to_hd24_source_project, id),
            "hd24_to_hd24_source_song" => set_id(&mut layout.hd24_to_hd24_source_song, id),
            "hd24_to_hd24_target_drive" => set_id(&mut layout.hd24_to_hd24_target_drive, id),
            "hd24_to_hd24_target_project" => set_id(&mut layout.hd24_to_hd24_target_project, id),
            "hd24_to_hd24_target_song" => set_id(&mut layout.hd24_to_hd24_target_song, id),
            "button_hd24_to_hd24_transfer" => set_id(&mut layout.button_hd24_to_hd24_transfer, id),
            _ => {}
        }
    }
}

fn assign_to_hd24_ids(layout: &mut fluid_ui::HD24Layout) {
    for (field, id) in TO_HD24_IDS {
        match field {
            "tab_tohd24" => set_id(&mut layout.tab_tohd24, id),
            "button_transfertohd24" => set_id(&mut layout.button_transfertohd24, id),
            "stop_transfer" => set_id(&mut layout.stop_transfer, id),
            "filename1" => set_id(&mut layout.filename1, id),
            "filename2" => set_id(&mut layout.filename2, id),
            "filename3" => set_id(&mut layout.filename3, id),
            "filename4" => set_id(&mut layout.filename4, id),
            "filename5" => set_id(&mut layout.filename5, id),
            "filename6" => set_id(&mut layout.filename6, id),
            "filename7" => set_id(&mut layout.filename7, id),
            "filename8" => set_id(&mut layout.filename8, id),
            "filename9" => set_id(&mut layout.filename9, id),
            "filename10" => set_id(&mut layout.filename10, id),
            "filename11" => set_id(&mut layout.filename11, id),
            "filename12" => set_id(&mut layout.filename12, id),
            "filename13" => set_id(&mut layout.filename13, id),
            "filename14" => set_id(&mut layout.filename14, id),
            "filename15" => set_id(&mut layout.filename15, id),
            "filename16" => set_id(&mut layout.filename16, id),
            "filename17" => set_id(&mut layout.filename17, id),
            "filename18" => set_id(&mut layout.filename18, id),
            "filename19" => set_id(&mut layout.filename19, id),
            "filename20" => set_id(&mut layout.filename20, id),
            "filename21" => set_id(&mut layout.filename21, id),
            "filename22" => set_id(&mut layout.filename22, id),
            "filename23" => set_id(&mut layout.filename23, id),
            "filename24" => set_id(&mut layout.filename24, id),
            "button_moveup" => set_id(&mut layout.button_moveup, id),
            "button_movedown" => set_id(&mut layout.button_movedown, id),
            "button_load" => set_id(&mut layout.button_load, id),
            "button_clear" => set_id(&mut layout.button_clear, id),
            "trackaction1" => set_id(&mut layout.trackaction1, id),
            "trackaction2" => set_id(&mut layout.trackaction2, id),
            "trackaction3" => set_id(&mut layout.trackaction3, id),
            "trackaction4" => set_id(&mut layout.trackaction4, id),
            "trackaction5" => set_id(&mut layout.trackaction5, id),
            "trackaction6" => set_id(&mut layout.trackaction6, id),
            "trackaction7" => set_id(&mut layout.trackaction7, id),
            "trackaction8" => set_id(&mut layout.trackaction8, id),
            "trackaction9" => set_id(&mut layout.trackaction9, id),
            "trackaction10" => set_id(&mut layout.trackaction10, id),
            "trackaction11" => set_id(&mut layout.trackaction11, id),
            "trackaction12" => set_id(&mut layout.trackaction12, id),
            "trackaction13" => set_id(&mut layout.trackaction13, id),
            "trackaction14" => set_id(&mut layout.trackaction14, id),
            "trackaction15" => set_id(&mut layout.trackaction15, id),
            "trackaction16" => set_id(&mut layout.trackaction16, id),
            "trackaction17" => set_id(&mut layout.trackaction17, id),
            "trackaction18" => set_id(&mut layout.trackaction18, id),
            "trackaction19" => set_id(&mut layout.trackaction19, id),
            "trackaction20" => set_id(&mut layout.trackaction20, id),
            "trackaction21" => set_id(&mut layout.trackaction21, id),
            "trackaction22" => set_id(&mut layout.trackaction22, id),
            "trackaction23" => set_id(&mut layout.trackaction23, id),
            "trackaction24" => set_id(&mut layout.trackaction24, id),
            "tohd24_startoffset" => set_id(&mut layout.tohd24_startoffset, id),
            _ => {}
        }
    }
}

fn add_missing_widgets(layout: &mut fluid_ui::HD24Layout) {
    layout.tabCopyToPC.begin();
    let mut from = menu::Choice::default()
        .with_pos(265, 115)
        .with_size(105, 20)
        .with_label("From:");
    from.set_id("copy_from");
    from.set_down_frame(enums::FrameType::BorderBox);
    from.set_label_size(12);
    from.set_text_size(12);
    from.deactivate();

    let mut to = menu::Choice::default()
        .with_pos(395, 115)
        .with_size(105, 20)
        .with_label("To:");
    to.set_id("copy_to");
    to.set_down_frame(enums::FrameType::BorderBox);
    to.set_label_size(12);
    to.set_text_size(12);
    to.deactivate();

    let mut browse = button::Button::default()
        .with_pos(505, 175)
        .with_size(85, 20)
        .with_label("Browse...");
    browse.set_id("copy_browse");
    browse.set_label_size(12);
    browse.set_tooltip("Choose the directory that receives the WAV files.");
    browse.set_callback(|_| choose_copy_directory());

    layout.tabCopyToPC.end();

    layout.fromtime.hide();
    layout.totime.hide();
    layout.batch_stuff.hide();
    layout.transfer_list.hide();
    layout.button_addtobatch.hide();
    layout.button_removefrombatch.hide();
    layout.fromto.set_label("Range...");
}

fn populate_choices(layout: &mut fluid_ui::HD24Layout) {
    for choice in RATE_CHOICES {
        layout.atrate.add_choice(&choice.to_string());
        layout.ratechoice.add_choice(&choice.to_string());
    }
    for choice in TRACK_CHOICES {
        layout.attracks.add_choice(&choice.to_string());
    }
    for choice in CopyFormat::ALL {
        layout.fileformat.add_choice(choice.description());
    }
    layout.ratechoice.add_choice("user");
    layout.atrate.set_value(1);
    layout.attracks.set_value(5);
    layout.fileformat.set_value(1);
    layout.ratechoice.set_value(1);
    layout.sizelimitdropdown.set_value(2);
    layout.autosplit.set_checked(true);
    layout.sizelimit.set_value("1073741824");
    layout.stamprate.set_value("48000");
    layout.stamprate.deactivate();
    layout
        .projectdir
        .set_value(&settings::last_project_dir().unwrap_or_else(|| ".".to_owned()));
    populate_to_hd24_choices(layout);
}

fn populate_to_hd24_choices(layout: &mut fluid_ui::HD24Layout) {
    let labels = to_hd24_action_labels();
    for choice in [
        &mut layout.trackaction1,
        &mut layout.trackaction2,
        &mut layout.trackaction3,
        &mut layout.trackaction4,
        &mut layout.trackaction5,
        &mut layout.trackaction6,
        &mut layout.trackaction7,
        &mut layout.trackaction8,
        &mut layout.trackaction9,
        &mut layout.trackaction10,
        &mut layout.trackaction11,
        &mut layout.trackaction12,
        &mut layout.trackaction13,
        &mut layout.trackaction14,
        &mut layout.trackaction15,
        &mut layout.trackaction16,
        &mut layout.trackaction17,
        &mut layout.trackaction18,
        &mut layout.trackaction19,
        &mut layout.trackaction20,
        &mut layout.trackaction21,
        &mut layout.trackaction22,
        &mut layout.trackaction23,
        &mut layout.trackaction24,
    ] {
        for label in &labels {
            choice.add_choice(label);
        }
        choice.set_value(2);
    }
}

fn to_hd24_action_labels() -> Vec<String> {
    let mut labels = vec!["Erase".to_owned(), "SMPTE".to_owned(), "Mono".to_owned()];
    for number in 1..=MAX_TRACKS {
        labels.push(format!("Tr.{number}"));
    }
    labels
}

fn configure_drive_safety(layout: &mut fluid_ui::HD24Layout) {
    let write_enabled = settings::drive_write_enabled();
    layout.drivesafety_readonly.set_value(!write_enabled);
    layout.drivesafety_readwrite.set_value(write_enabled);
}

fn configure_duration_hint(layout: &mut fluid_ui::HD24Layout) {
    for index in 0..layout.songinfogroup.children() {
        let Some(mut child) = layout.songinfogroup.child(index) else {
            continue;
        };
        if child.label() != "hours:minutes:seconds.frames" {
            continue;
        }
        set_id(&mut child, "song_duration_hint");
        let (label_width, _) = child.measure_label();
        child.set_size(label_width.max(195) + 8, child.h());
        return;
    }
}

pub(crate) fn set_drive_safety(write_enabled: bool) {
    settings::set_drive_write_enabled(write_enabled);
    if let Some(mut button) = app::widget_from_id::<button::RoundButton>("drivesafety_readonly") {
        button.set_value(!write_enabled);
    }
    if let Some(mut button) = app::widget_from_id::<button::RoundButton>("drivesafety_readwrite") {
        button.set_value(write_enabled);
    }
    let reopen = stored_catalog()
        .filter(|catalog| !catalog.path.as_os_str().is_empty())
        .map(|catalog| catalog.path);
    if let Some(path) = reopen {
        let _ = reload_catalog_and_probe(&path);
    }
}

fn show_help(id: &'static str) {
    if id == "help_drive_info" {
        let catalog = stored_catalog();
        dialog::message_default(&drive_info_text(catalog.as_ref()));
        return;
    }
    if let Some(text) = help_text(id) {
        dialog::message_default(text);
    }
}

fn wire_help_buttons(layout: &mut fluid_ui::HD24Layout) {
    for (button, id) in [
        (&mut layout.help_drive_info, "help_drive_info"),
        (&mut layout.help_drive_safety, "help_drive_safety"),
        (&mut layout.help_locate_points, "help_locate_points"),
        (&mut layout.help_split_size, "help_split_size"),
        (&mut layout.help_rate_stamp, "help_rate_stamp"),
        (
            &mut layout.button_transfertohd24help,
            "help_transfer_to_hd24",
        ),
    ] {
        let id: &'static str = id;
        set_id(button, id);
        button.set_callback(move |_| show_help(id));
    }
}

fn wire_callbacks(layout: &mut fluid_ui::HD24Layout) {
    layout
        .drive1button
        .set_callback(|_| drive_button_clicked(0));
    layout
        .drive2button
        .set_callback(|_| drive_button_clicked(1));
    layout
        .drivesafety_readonly
        .set_callback(|_| set_drive_safety(false));
    layout
        .drivesafety_readwrite
        .set_callback(|_| set_drive_safety(true));
    layout.rename_drive.set_callback(|_| rename_drive());
    layout.atrate.set_callback(|_| refresh_free_space());
    layout.attracks.set_callback(|_| refresh_free_space());
    layout
        .create_driveimage
        .set_callback(|_| create_new_image_ui());
    layout.projectname.set_callback(|_| {
        persist_project_selection();
        refresh_song_choice();
    });
    layout.songname.set_callback(|_| {
        persist_song_selection();
        refresh_song_info();
    });
    layout
        .locatepoints
        .set_callback(|_| update_locate_controls());
    layout
        .button_setlocatepoint
        .set_callback(|_| edit_locate_point_ui());
    layout
        .button_golocatepoint
        .set_callback(|_| go_to_locate_point());
    layout
        .song_track_slip
        .set_callback(|_| update_track_slip_controls());
    layout
        .button_edit_track_slip
        .set_callback(|_| edit_track_slip_ui());
    wire_track_slip_step_button(&mut layout.button_track_slip_minus, -1);
    layout
        .button_track_slip_reset
        .set_callback(|_| reset_selected_track_slip());
    wire_track_slip_step_button(&mut layout.button_track_slip_plus, 1);
    layout
        .writeprotected
        .set_callback(|_| update_song_write_protection());
    layout.rename_project.set_callback(|_| rename_project());
    layout.delete_project.set_callback(|_| delete_project_ui());
    layout.create_project.set_callback(|_| create_project_ui());
    layout.rename_song.set_callback(|_| rename_song());
    layout.delete_song.set_callback(|_| delete_song_ui());
    layout.create_song.set_callback(|_| create_song_ui());
    layout
        .button_invert_tracks
        .set_callback(|_| set_copy_tracks(&TrackSelection::Invert));
    layout
        .transfersource_mixleft
        .set_callback(|_| refresh_copy_mix_state());
    layout
        .transfersource_mixright
        .set_callback(|_| refresh_copy_mix_state());
    layout.fromto.set_callback(|_| open_range_dialog());
    layout
        .projectdir
        .set_callback(|_| update_project_dir_from_widget());
    layout
        .customrate
        .set_callback(|_| refresh_copy_rate_state());
    layout.ratechoice.set_callback(|_| {
        let value = choice_value("copy_ratechoice") as usize;
        if let Some(rate) = RATE_CHOICES.get(value) {
            set_input("copy_sample_rate", &rate.to_string());
        }
    });
    layout
        .autosplit
        .set_callback(|_| refresh_copy_split_state());
    layout
        .sizelimitdropdown
        .set_callback(|_| refresh_copy_split_state());
    layout.button_transfertopc.set_callback(|_| copy_to_pc_ui());
    layout.button_load.set_callback(|_| choose_to_hd24_file());
    layout.button_clear.set_callback(|_| clear_to_hd24_files());
    layout
        .button_moveup
        .set_callback(|_| move_to_hd24_files(-1));
    layout
        .button_movedown
        .set_callback(|_| move_to_hd24_files(1));
    layout
        .button_transfertohd24
        .set_callback(|_| copy_to_hd24_ui());
    layout
        .hd24_to_hd24_target_drive
        .set_callback(|_| super::refresh_hd24_to_hd24_target_projects());
    layout
        .hd24_to_hd24_target_project
        .set_callback(|_| super::refresh_hd24_to_hd24_target_songs());
    layout
        .button_hd24_to_hd24_transfer
        .set_callback(|_| super::copy_hd24_to_hd24_ui());
    layout
        .stop_transfer
        .set_callback(|_| cancel_active_transfer());
    set_transfer_cancel_visible(false);
}
