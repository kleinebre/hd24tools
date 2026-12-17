//! FLTK view and command handlers for the Mixer tab.

use super::*;
use hd24_rust::{MIXER_CHANNELS, MixerChannel, MixerState};
use std::sync::{Mutex, MutexGuard, OnceLock};

static MIXER: OnceLock<Mutex<MixerState>> = OnceLock::new();

fn mixer() -> MutexGuard<'static, MixerState> {
    let mutex = MIXER.get_or_init(|| Mutex::new(MixerState::new(MIXER_CHANNELS, 48_000)));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub fn state() -> MixerState {
    mixer().clone()
}

pub fn set_state(state: MixerState) {
    *mixer() = state;
}

/// Build the Mixer tab widgets.
#[allow(dead_code)]
pub fn build_tab() {
    let mut tab = group::Group::default()
        .with_pos(0, 45)
        .with_size(605, 465)
        .with_label("Mixer");
    tab.set_frame(enums::FrameType::UpBox);
    tab.set_color(enums::Color::Light2);
    tab.set_label_font(enums::Font::HelveticaBold);
    tab.set_label_size(12);
    tab.set_align(enums::Align::TopLeft);
    tab.begin();

    let mut selected = output::Output::default()
        .with_pos(12, 58)
        .with_size(150, 22)
        .with_label("Selected:");
    selected.set_id("mixer_selected");
    let mut master = input::Input::default()
        .with_pos(180, 58)
        .with_size(70, 22)
        .with_label("Master:");
    master.set_id("mixer_master_fader");
    master.set_value("90");
    master.set_callback(|_| apply_master_input());
    let mut mono = button::CheckButton::default()
        .with_pos(270, 58)
        .with_size(60, 22)
        .with_label("Mono");
    mono.set_id("mixer_mono");
    mono.set_callback(|widget| set_mono(widget.value()));
    let mut bypass = button::CheckButton::default()
        .with_pos(340, 58)
        .with_size(110, 22)
        .with_label("Bypass mixer");
    bypass.set_id("mixer_bypass");
    bypass.set_value(true);
    bypass.set_callback(|widget| set_global_bypass(widget.value()));

    let mut load = button::Button::default()
        .with_pos(470, 58)
        .with_size(58, 22)
        .with_label("Load...");
    load.set_id("mixer_load");
    load.set_callback(|_| load_dialog());
    let mut save = button::Button::default()
        .with_pos(534, 58)
        .with_size(58, 22)
        .with_label("Save...");
    save.set_id("mixer_save");
    save.set_callback(|_| save_dialog());

    for track in 0..MIXER_CHANNELS {
        let x = 12 + track as i32 * 24;
        let mut select = button::Button::default()
            .with_pos(x, 100)
            .with_size(22, 18)
            .with_label(&format!("{:02}", track + 1));
        select.set_id(&format!("mixer_select_{:02}", track + 1));
        select.set_callback(move |_| {
            let _ = select_channel(track);
        });

        let mut fader = input::Input::default().with_pos(x, 122).with_size(22, 18);
        fader.set_id(&format!("mixer_fader_{:02}", track + 1));
        fader.set_tooltip("Fader (90 = unity)");
        fader.set_callback(move |widget| {
            if let Ok(value) = widget.value().parse::<f32>() {
                let _ = set_fader(track, value);
            }
        });

        let mut pan = input::Input::default().with_pos(x, 144).with_size(22, 18);
        pan.set_id(&format!("mixer_pan_{:02}", track + 1));
        pan.set_tooltip("Pan (-1 = left, 1 = right)");
        pan.set_callback(move |widget| {
            if let Ok(value) = widget.value().parse::<f32>() {
                let _ = set_pan(track, value);
            }
        });

        let mut mute = button::CheckButton::default()
            .with_pos(x, 166)
            .with_size(22, 18)
            .with_label("M");
        mute.set_id(&format!("mixer_mute_{:02}", track + 1));
        mute.set_callback(move |widget| {
            let _ = set_mute(track, widget.value());
        });

        let mut solo = button::CheckButton::default()
            .with_pos(x, 188)
            .with_size(22, 18)
            .with_label("S");
        solo.set_id(&format!("mixer_solo_{:02}", track + 1));
        solo.set_callback(move |widget| {
            let _ = set_solo(track, widget.value());
        });

        let mut channel_bypass = button::CheckButton::default()
            .with_pos(x, 210)
            .with_size(22, 18)
            .with_label("B");
        channel_bypass.set_id(&format!("mixer_channel_bypass_{:02}", track + 1));
        channel_bypass.set_value(false);
        channel_bypass.set_callback(move |widget| {
            let _ = set_channel_bypass(track, widget.value());
        });
    }

    tab.end();
    refresh();
}

/// Refresh all widgets from the stored mixer state.
pub fn refresh() {
    let (selected, master, mono, bypass, channels) = {
        let state = mixer();
        (
            state.selected_channel,
            state.master_fader,
            state.mono,
            state.bypass,
            state.channels.clone(),
        )
    };
    set_output("mixer_selected", &format!("Track {}", selected + 1));
    set_input("mixer_master_fader", &master.to_string());
    for (index, channel) in channels.iter().enumerate() {
        let track = index + 1;
        set_input(
            &format!("mixer_fader_{track:02}"),
            &channel.fader.to_string(),
        );
        set_input(&format!("mixer_pan_{track:02}"), &channel.pan.to_string());
        super::set_check_value(&format!("mixer_mute_{track:02}"), channel.mute);
        super::set_check_value(&format!("mixer_solo_{track:02}"), channel.solo);
        super::set_check_value(&format!("mixer_channel_bypass_{track:02}"), channel.bypass);
    }
    super::set_check_value("mixer_mono", mono);
    super::set_check_value("mixer_bypass", bypass);
    super::fluid_setup::sync_mixer();
    super::fluid_setup::sync_recorder();
    super::playback_update_mixer();
}

/// Select one channel.
pub fn select_channel(track: usize) -> Result<(), hd24_rust::MixError> {
    mixer().set_selected_channel(track)?;
    refresh();
    Ok(())
}

/// Set one channel fader.
pub fn set_fader(track: usize, value: f32) -> Result<(), hd24_rust::MixError> {
    mixer().set_fader(track, value)?;
    refresh();
    Ok(())
}

/// Set one channel pan.
pub fn set_pan(track: usize, value: f32) -> Result<(), hd24_rust::MixError> {
    mixer().set_pan(track, value)?;
    refresh();
    Ok(())
}

/// Set one channel mute flag.
pub fn set_mute(track: usize, value: bool) -> Result<(), hd24_rust::MixError> {
    mixer().set_mute(track, value)?;
    refresh();
    Ok(())
}

/// Set one channel solo flag.
pub fn set_solo(track: usize, value: bool) -> Result<(), hd24_rust::MixError> {
    let mut state = mixer();
    state.set_solo(track, value)?;
    if value {
        state.set_selected_channel(track)?;
    }
    drop(state);
    refresh();
    Ok(())
}

/// Set one channel bypass flag.
pub fn set_channel_bypass(track: usize, value: bool) -> Result<(), hd24_rust::MixError> {
    mixer().set_channel_bypass(track, value)?;
    refresh();
    Ok(())
}

fn read_eq_band(channel: usize, band: usize) -> Result<hd24_rust::EqBand, hd24_rust::MixError> {
    let state = mixer();
    let channel = state
        .channel(channel)
        .ok_or(hd24_rust::MixError::ChannelOutOfRange(channel))?;
    channel
        .eq
        .get(band)
        .copied()
        .ok_or(hd24_rust::MixError::ChannelOutOfRange(band))
}

fn update_eq_band(
    channel: usize,
    band: usize,
    update: impl FnOnce(&mut hd24_rust::EqBand),
) -> Result<(), hd24_rust::MixError> {
    let mut value = read_eq_band(channel, band)?;
    update(&mut value);
    mixer().set_eq(channel, band, value)?;
    refresh();
    Ok(())
}

pub fn eq_band(channel: usize, band: usize) -> Option<hd24_rust::EqBand> {
    read_eq_band(channel, band).ok()
}

pub fn eq_enabled() -> bool {
    mixer().eq_enabled
}

pub fn set_eq_gain(channel: usize, band: usize, value: f32) -> Result<(), hd24_rust::MixError> {
    update_eq_band(channel, band, |eq| eq.gain_db = value)
}

pub fn set_eq_frequency(
    channel: usize,
    band: usize,
    value: f32,
) -> Result<(), hd24_rust::MixError> {
    update_eq_band(channel, band, |eq| eq.frequency = value)
}

pub fn set_eq_band_enabled(
    channel: usize,
    band: usize,
    value: bool,
) -> Result<(), hd24_rust::MixError> {
    update_eq_band(channel, band, |eq| eq.enabled = value)
}

pub fn set_global_eq(value: bool) {
    let _ = mixer().set_eq_enabled(value);
    refresh();
}

/// Set the global mixer bypass flag.
pub fn set_global_bypass(value: bool) {
    let _ = mixer().set_bypass(value);
    refresh();
}

/// Set mono master output.
pub fn set_mono(value: bool) {
    let _ = mixer().set_mono(value);
    refresh();
}

/// Set the master fader.
pub fn set_master_fader(value: f32) {
    if mixer().set_master_fader(value).is_ok() {
        refresh();
    }
}

/// Return the selected channel.
pub fn selected_channel() -> usize {
    mixer().selected_channel
}

/// Return the global bypass flag.
pub fn global_bypass() -> bool {
    mixer().bypass
}

/// Return the master fader value.
pub fn master_fader() -> f32 {
    mixer().master_fader
}

/// Return the current mixer state for generated-widget synchronization.
pub fn snapshot() -> (usize, f32, bool, bool, Vec<MixerChannel>) {
    let state = mixer();
    (
        state.selected_channel,
        state.master_fader,
        state.mono,
        state.bypass,
        state.channels.clone(),
    )
}

/// Load C++-compatible mixer settings from `path`.
pub fn load(path: &Path) -> Result<(), String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("Cannot read mix file: {error}"))?;
    let mut loaded = MixerState::from_mix_text(&text)
        .map_err(|error| format!("Cannot parse mix file: {error}"))?;
    let _ = loaded.set_bypass(false);
    *mixer() = loaded;
    refresh();
    Ok(())
}

/// Save C++-compatible mixer settings to `path`.
pub fn save(path: &Path) -> Result<(), String> {
    std::fs::write(path, mixer().to_mix_text())
        .map_err(|error| format!("Cannot write mix file: {error}"))
}

fn apply_master_input() {
    if let Ok(value) = super::input_value("mixer_master_fader").parse::<f32>() {
        set_master_fader(value);
    }
}

pub fn load_dialog() {
    let mut chooser = dialog::NativeFileChooser::new(dialog::NativeFileChooserType::BrowseFile);
    chooser.set_filter("*.mix");
    if let Some(dir) = crate::settings::last_dir("mixer_load") {
        let _ = chooser.set_directory(&dir);
    }
    match chooser.try_show() {
        Ok(dialog::NativeFileChooserAction::Success) => {
            let path = chooser.filename();
            crate::settings::remember_path_dir("mixer_load", &path);
            if let Err(error) = load(Path::new(&path)) {
                set_output("status_message", &error);
            }
        }
        Ok(_) => {}
        Err(error) => set_output(
            "status_message",
            &format!("Cannot open mix file chooser: {error}"),
        ),
    }
}

pub fn save_dialog() {
    let mut chooser = dialog::NativeFileChooser::new(dialog::NativeFileChooserType::BrowseSaveFile);
    chooser.set_filter("*.mix");
    if let Some(dir) = crate::settings::last_dir("mixer_save") {
        let _ = chooser.set_directory(&dir);
    }
    match chooser.try_show() {
        Ok(dialog::NativeFileChooserAction::Success) => {
            let path = chooser.filename();
            crate::settings::remember_path_dir("mixer_save", &path);
            if let Err(error) = save(Path::new(&path)) {
                set_output("status_message", &error);
            }
        }
        Ok(_) => {}
        Err(error) => set_output(
            "status_message",
            &format!("Cannot open mix file chooser: {error}"),
        ),
    }
}
