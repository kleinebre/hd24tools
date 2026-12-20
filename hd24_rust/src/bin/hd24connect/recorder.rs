//! FLTK view and command handlers for the Recorder tab.

use super::control::PeakMode;
use super::*;
#[cfg(test)]
use hd24_rust::required_capture_bytes_per_second;
use hd24_rust::{
    InputRoutingPreset, LOCATE_LOOP_END, LOCATE_LOOP_START, LOCATE_POINT_COUNT, LOCATE_PUNCH_IN,
    LOCATE_PUNCH_OUT, RecorderError, RecorderState, ScrubDirection, TransportState,
};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

static RECORDER: OnceLock<Mutex<RecorderState>> = OnceLock::new();

/// A transport/LRC button that can be latched by a right-click so that a
/// following left-click on another button forms a pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HeldButton {
    #[default]
    None,
    SetLocate,
    Record,
    Play,
    Stop,
    Rewind,
    FastForward,
}

static HELD_BUTTON: OnceLock<Mutex<HeldButton>> = OnceLock::new();
static PRESSED_BUTTON: OnceLock<Mutex<HeldButton>> = OnceLock::new();
static LOCATE_WAMPLES: OnceLock<Mutex<Vec<u32>>> = OnceLock::new();
static LAST_ARM_TRACK: OnceLock<Mutex<Option<usize>>> = OnceLock::new();
static ARM_RANGE_MARKERS: OnceLock<Mutex<Option<(usize, usize)>>> = OnceLock::new();
static MOUNT_SPEED_BYTES_PER_SECOND: OnceLock<Mutex<u64>> = OnceLock::new();
static MOUNT_MAX_STALL: OnceLock<Mutex<Duration>> = OnceLock::new();

/// Song metadata shown on the recorder LCD, mirroring the C++ `song()` display.
#[derive(Default)]
struct SongDisplay {
    id: u32,
    name: String,
    tracks: u32,
    write_protected: bool,
    present: bool,
}

static SONG_DISPLAY: OnceLock<Mutex<SongDisplay>> = OnceLock::new();

const PEAK_MAX_HOLD: u32 = 33;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeakDisplay {
    pub level: usize,
    pub peak: usize,
}

#[derive(Clone, Copy, Default)]
struct PeakTrack {
    mode: PeakMode,
    level: usize,
    hold_time: u32,
}

#[derive(Clone)]
struct PeakState {
    mode: PeakMode,
    tracks: Vec<PeakTrack>,
}

impl Default for PeakState {
    fn default() -> Self {
        Self {
            mode: PeakMode::default(),
            tracks: vec![PeakTrack::default(); MAX_TRACKS],
        }
    }
}

static PEAK_STATE: OnceLock<Mutex<PeakState>> = OnceLock::new();

fn peak_state() -> MutexGuard<'static, PeakState> {
    let mutex = PEAK_STATE.get_or_init(|| Mutex::new(PeakState::default()));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn reset_peak_track(track: &mut PeakTrack) {
    track.level = 0;
    track.hold_time = 0;
}

fn song_display() -> MutexGuard<'static, SongDisplay> {
    let mutex = SONG_DISPLAY.get_or_init(|| Mutex::new(SongDisplay::default()));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Return the LCD song display metadata.
pub fn lcd_song_info() -> (u32, String, u32, bool, bool) {
    let info = song_display();
    (
        info.id,
        info.name.clone(),
        info.tracks,
        info.write_protected,
        info.present,
    )
}

/// Whether recorder currently has a loaded song selection.
pub fn song_present() -> bool {
    song_display().present
}

/// Build the first LCD line, mirroring the C++ `song()` display.
pub fn lcd_song_line1(id: u32, name: &str) -> String {
    let short: String = name.chars().take(10).collect();
    let ending = if name.chars().count() > 10 {
        "\u{4}"
    } else {
        "\""
    };
    format!("S{id:02}:\"{short}{ending}")
}

/// Build the second LCD line with C++ control-byte icons.
pub fn lcd_status_line2(timecode: &str, write_protected: bool, tracks: u32) -> String {
    let hours = timecode.get(..8).unwrap_or("00:00:00");
    let frames = timecode.get(9..11).unwrap_or("00");
    let protect = if write_protected { "\u{1}" } else { "\u{2}" };
    format!("{hours}:{frames} {protect}{tracks:02}t")
}

fn recorder() -> MutexGuard<'static, RecorderState> {
    let mutex = RECORDER.get_or_init(|| Mutex::new(RecorderState::new(MAX_TRACKS, 48_000)));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn mount_speed_bytes() -> MutexGuard<'static, u64> {
    let mutex = MOUNT_SPEED_BYTES_PER_SECOND.get_or_init(|| Mutex::new(0));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn mount_max_stall() -> MutexGuard<'static, Duration> {
    let mutex = MOUNT_MAX_STALL.get_or_init(|| Mutex::new(Duration::ZERO));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Store the measured mount write speed and worst stall for subsequent songs.
pub fn set_mount_speed_details(bytes_per_second: u64, max_stall: Duration) {
    *mount_speed_bytes() = bytes_per_second;
    *mount_max_stall() = max_stall;
    let mut state = recorder();
    state.set_drive_bytes_per_second(bytes_per_second);
    state.set_drive_max_stall(max_stall);
}

/// Clear all mount-speed measurements.
pub fn reset_mount_speed() {
    set_mount_speed_details(0, Duration::ZERO);
}

/// Store the measured mount write speed for subsequent song selections.
#[cfg(test)]
pub fn set_mount_speed_bytes_per_second(bytes_per_second: u64) {
    *mount_speed_bytes() = bytes_per_second;
    recorder().set_drive_bytes_per_second(bytes_per_second);
}

/// Return the measured mount write speed for the current drive.
pub fn mount_speed_bytes_per_second() -> u64 {
    *mount_speed_bytes()
}

fn held_state() -> MutexGuard<'static, HeldButton> {
    let mutex = HELD_BUTTON.get_or_init(|| Mutex::new(HeldButton::None));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn pressed_state() -> MutexGuard<'static, HeldButton> {
    let mutex = PRESSED_BUTTON.get_or_init(|| Mutex::new(HeldButton::None));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn locate_wamples() -> MutexGuard<'static, Vec<u32>> {
    let mutex = LOCATE_WAMPLES.get_or_init(|| Mutex::new(vec![0; LOCATE_POINT_COUNT]));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn last_arm_track_state() -> MutexGuard<'static, Option<usize>> {
    let mutex = LAST_ARM_TRACK.get_or_init(|| Mutex::new(None));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn arm_range_marker_state() -> MutexGuard<'static, Option<(usize, usize)>> {
    let mutex = ARM_RANGE_MARKERS.get_or_init(|| Mutex::new(None));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub fn last_arm_track() -> Option<usize> {
    *last_arm_track_state()
}

pub fn arm_range_markers() -> Option<(usize, usize)> {
    *arm_range_marker_state()
}

pub fn reset_arm_history() {
    *last_arm_track_state() = None;
    *arm_range_marker_state() = None;
}

fn record_arm_click(track: usize, markers: Option<(usize, usize)>) {
    *last_arm_track_state() = Some(track);
    *arm_range_marker_state() = markers;
}

fn loop_bounds(wamples: u32, locate_points: &[u32]) -> (u32, u32) {
    let start = locate_points.get(LOCATE_LOOP_START).copied().unwrap_or(0);
    let mut end = locate_points
        .get(LOCATE_LOOP_END)
        .copied()
        .unwrap_or(wamples);
    if end == 0 || end > wamples {
        end = wamples;
    }
    (start.min(end.saturating_sub(1)), end)
}

pub fn state() -> RecorderState {
    recorder().clone()
}

pub fn set_locate_mode(active: bool) {
    if active {
        set_held_button(HeldButton::SetLocate);
        return;
    }
    if held_button() == HeldButton::SetLocate {
        set_held_button(HeldButton::None);
    }
}

pub fn set_locate_preview(active: bool) {
    match held_button() {
        HeldButton::SetLocate => super::fluid_setup::apply_set_locate_highlight(true),
        HeldButton::None => super::fluid_setup::apply_set_locate_highlight(active),
        _ => super::fluid_setup::apply_set_locate_highlight(false),
    }
}

/// Finish a momentary left-click gesture on SET LOC.
///
/// A click while the button is held releases the latch so the button springs
/// back up; otherwise the preview is cleared and the right-click hint is shown.
pub fn set_locate_click_release() {
    let was_held = set_locate_mode_active();
    set_locate_preview(false);
    if was_held {
        set_locate_mode(false);
        return;
    }
    super::fluid_setup::lcd_show_set_locate_hint();
}

pub fn set_locate_mode_active() -> bool {
    held_button() == HeldButton::SetLocate
}

/// The button currently latched by a right-click, if any.
pub fn held_button() -> HeldButton {
    *held_state()
}

/// The button currently shown pressed by a left mouse-down, if any.
pub fn pressed_button() -> HeldButton {
    *pressed_state()
}

fn store_held(button: HeldButton) {
    *held_state() = button;
}

fn store_pressed(button: HeldButton) {
    *pressed_state() = button;
}

fn reset_holds() {
    store_held(HeldButton::None);
    store_pressed(HeldButton::None);
    super::fluid_setup::apply_set_locate_highlight(false);
}

/// Latch a button for pairing, replacing any previously held button.
pub fn set_held_button(button: HeldButton) {
    store_held(button);
    super::fluid_setup::apply_set_locate_highlight(button == HeldButton::SetLocate);
    refresh();
}

/// Right-click behaviour: latch the button, or release it if already held.
pub fn toggle_hold(button: HeldButton) {
    if held_button() == button {
        set_held_button(HeldButton::None);
        return;
    }
    set_pressed_button(HeldButton::None);
    set_held_button(button);
}

pub fn set_pressed_button(button: HeldButton) {
    store_pressed(button);
    refresh();
}

fn complete_record_pair() {
    set_held_button(HeldButton::None);
    set_pressed_button(HeldButton::None);
    let armed = recorder().any_armed();
    if !armed {
        super::fluid_setup::lcd_show_no_tracks_armed();
        return;
    }
    send_command(Command::Recorder(RecorderCommand::Record(true)));
    send_command(Command::Recorder(RecorderCommand::Play));
}

/// Left mouse press on the REC transport button.
pub fn rec_button_press() {
    match held_button() {
        HeldButton::Play => {
            complete_record_pair();
            return;
        }
        HeldButton::Record => {
            set_held_button(HeldButton::None);
            return;
        }
        _ => {}
    }
    set_pressed_button(HeldButton::Record);
}

/// Left mouse release on the REC transport button.
pub fn rec_button_release() {
    if pressed_button() != HeldButton::Record {
        return;
    }
    set_pressed_button(HeldButton::None);
    let stopped = recorder().transport == TransportState::Stopped;
    if stopped {
        super::fluid_setup::lcd_show_set_locate_hint();
    }
}

/// Right mouse press on the PLAY transport button.
///
/// With nothing else held, start the transport as a left-click would and keep
/// PLAY latched so it stays shown pressed for pairing. If a button is already
/// held, fall back to toggling the latch.
pub fn play_button_right_press() {
    if held_button() != HeldButton::None {
        toggle_hold(HeldButton::Play);
        return;
    }
    play_button_press();
    set_pressed_button(HeldButton::None);
    set_held_button(HeldButton::Play);
}

/// Left mouse press on the PLAY transport button.
pub fn play_button_press() {
    match held_button() {
        HeldButton::Record => {
            complete_record_pair();
            return;
        }
        HeldButton::Play => {
            set_pressed_button(HeldButton::Play);
            return;
        }
        HeldButton::Stop => {
            set_held_button(HeldButton::None);
        }
        _ => {}
    }
    let recording = recorder().recording;
    if recording {
        send_command(Command::Recorder(RecorderCommand::Record(false)));
        return;
    }
    set_pressed_button(HeldButton::Play);
    send_command(Command::Recorder(RecorderCommand::Play));
}

/// Left mouse release on the PLAY transport button.
pub fn play_button_release() {
    if pressed_button() == HeldButton::Play {
        let was_latched = held_button() == HeldButton::Play;
        set_pressed_button(HeldButton::None);
        if was_latched {
            set_held_button(HeldButton::None);
        }
    }
}

pub fn set_locate_points(points: &[u32]) {
    let mut stored = locate_wamples();
    stored.clear();
    stored.extend_from_slice(points);
    stored.truncate(LOCATE_POINT_COUNT);
    stored.resize(LOCATE_POINT_COUNT, 0);
}

pub fn set_locate_point(index: usize, wample: u32) -> bool {
    let mut stored = locate_wamples();
    match stored.get_mut(index) {
        Some(point) => {
            *point = wample;
            true
        }
        None => false,
    }
}

pub fn locate_point(index: usize) -> Option<u32> {
    locate_wamples().get(index).copied()
}

pub fn apply_state(state: RecorderState) {
    *recorder() = state;
    refresh();
}

#[cfg(test)]
pub fn replace_state_without_refresh(state: RecorderState) {
    *recorder() = state;
}

/// Re-apply the operator's persistent settings after song metadata was reloaded.
pub fn restore_user_state(previous: &RecorderState) {
    recorder().restore_user_state(previous);
    refresh();
}

/// Build the Recorder tab widgets.
#[allow(dead_code)]
pub fn build_tab() {
    let mut tab = group::Group::default()
        .with_pos(0, 45)
        .with_size(605, 465)
        .with_label("Recorder");
    tab.set_frame(enums::FrameType::UpBox);
    tab.set_color(enums::Color::Light2);
    tab.set_label_font(enums::Font::HelveticaBold);
    tab.set_label_size(12);
    tab.set_align(enums::Align::TopLeft);
    tab.begin();

    let mut song = output::Output::default()
        .with_pos(12, 58)
        .with_size(360, 22)
        .with_label("Song:");
    song.set_id("recorder_song");
    let mut transport = output::Output::default()
        .with_pos(380, 58)
        .with_size(100, 22)
        .with_label("State:");
    transport.set_id("recorder_transport");
    let mut position = output::Output::default()
        .with_pos(490, 58)
        .with_size(100, 22)
        .with_label("Wample:");
    position.set_id("recorder_position");

    let mut play_button = button::Button::default()
        .with_pos(12, 94)
        .with_size(70, 24)
        .with_label("Play");
    play_button.set_id("recorder_play");
    play_button.set_callback(|_| send_command(Command::Recorder(RecorderCommand::Play)));
    let mut pause_button = button::Button::default()
        .with_pos(88, 94)
        .with_size(70, 24)
        .with_label("Pause");
    pause_button.set_id("recorder_pause");
    pause_button.set_callback(|_| send_command(Command::Recorder(RecorderCommand::Pause)));
    let mut stop_button = button::Button::default()
        .with_pos(164, 94)
        .with_size(70, 24)
        .with_label("Stop");
    stop_button.set_id("recorder_stop");
    stop_button.set_callback(|_| send_command(Command::Recorder(RecorderCommand::Stop)));
    let mut loop_toggle = button::CheckButton::default()
        .with_pos(250, 94)
        .with_size(70, 24)
        .with_label("Loop");
    loop_toggle.set_id("recorder_loop");
    loop_toggle.set_callback(|widget| set_loop_enabled(widget.value()));

    let mut start = input::Input::default()
        .with_pos(340, 94)
        .with_size(100, 24)
        .with_label("Loop start:");
    start.set_id("recorder_loop_start");
    start.set_value("0");
    start.set_callback(|_| apply_loop_inputs());
    let mut end = input::Input::default()
        .with_pos(470, 94)
        .with_size(120, 24)
        .with_label("Loop end:");
    end.set_id("recorder_loop_end");
    end.set_value("0");
    end.set_callback(|_| apply_loop_inputs());

    for track in 0..MAX_TRACKS {
        let column = track % 12;
        let row = track / 12;
        let x = 12 + column as i32 * 49;
        let y = 136 + row as i32 * 34;
        let mut arm = button::CheckButton::default()
            .with_pos(x, y)
            .with_size(45, 24)
            .with_label(&format!("{:02}", track + 1));
        arm.set_id(&format!("recorder_arm_{:02}", track + 1));
        arm.set_tooltip(&format!("Arm track {}", track + 1));
        arm.set_callback(move |widget| {
            let _ = set_arm(track, widget.value());
        });
    }

    let mut preview = button::Button::default()
        .with_pos(12, 214)
        .with_size(180, 26)
        .with_label("Render stereo preview...");
    preview.set_id("recorder_preview");
    preview.set_tooltip("Write a short mixdown WAV without live audio hardware.");
    preview.set_callback(|_| preview_dialog());

    tab.end();
    refresh();
}

/// Refresh all widgets from the stored recorder state.
pub fn refresh() {
    let state = recorder();
    let transport = match state.transport {
        TransportState::Stopped => "STOP",
        TransportState::Playing => "PLAY",
        TransportState::Paused => "PAUSE",
        TransportState::Scrubbing => "SCRUB",
    };
    set_output("recorder_transport", transport);
    set_output("recorder_position", &state.position_wample.to_string());
    let armed = state.armed.clone();
    drop(state);
    for (index, armed) in armed.iter().enumerate() {
        super::set_check_value(&format!("recorder_arm_{:02}", index + 1), *armed);
    }
    super::fluid_setup::sync_recorder();
}

/// Load song metadata into the recorder state.
#[cfg(test)]
pub fn set_song(
    name: &str,
    sample_rate: u32,
    wamples: u32,
    id: u32,
    tracks: u32,
    write_protected: bool,
) {
    set_mount_speed_bytes_per_second(required_capture_bytes_per_second(96_000, MAX_TRACKS));
    set_song_with_locate_points(name, sample_rate, wamples, id, tracks, write_protected, &[]);
}

fn apply_song_locate_state(
    state: &mut RecorderState,
    sample_rate: u32,
    wamples: u32,
    write_protected: bool,
    locate_points: &[u32],
    loop_enabled: bool,
) -> (u32, u32) {
    state.sample_rate = sample_rate.max(1);
    state.set_song_length(wamples);
    state.set_write_protected(write_protected);
    state.set_writable(super::write_mode_error().is_none());
    state.set_input_available(true);
    state.set_drive_bytes_per_second(mount_speed_bytes_per_second());
    state.set_drive_max_stall(*mount_max_stall());
    if let Some(wample) = locate_points.get(LOCATE_PUNCH_IN) {
        state.set_punch_in(*wample);
    }
    if let Some(wample) = locate_points.get(LOCATE_PUNCH_OUT)
        && !state.set_punch_out(*wample)
    {
        state.punch_out_wample = state.punch_in_wample;
    }
    let (start, end) = loop_bounds(wamples, locate_points);
    let _ = state.set_loop(start, end, loop_enabled);
    (start, end)
}

fn apply_song_locate_ui(
    name: &str,
    id: u32,
    tracks: u32,
    write_protected: bool,
    start: u32,
    end: u32,
    locate_points: &[u32],
) {
    {
        let mut info = song_display();
        info.id = id;
        info.name = name.to_owned();
        info.tracks = tracks;
        info.write_protected = write_protected;
        info.present = true;
    }
    set_output("recorder_song", name);
    set_input("recorder_loop_start", &start.to_string());
    set_input("recorder_loop_end", &end.to_string());
    set_locate_points(locate_points);
    super::fluid_setup::lcd_cancel_timed();
    refresh();
}

pub fn set_song_with_locate_points(
    name: &str,
    sample_rate: u32,
    wamples: u32,
    id: u32,
    tracks: u32,
    write_protected: bool,
    locate_points: &[u32],
) {
    let (start, end) = {
        let mut state = recorder();
        state.set_logical_channels(tracks as usize);
        state.clear_track_selection();
        reset_arm_history();
        state.stop();
        state.auto_rec = false;
        state.all_input = false;
        state.punch_enabled = false;
        state.punch_in_wample = 0;
        state.punch_out_wample = wamples;
        state.rehearsal = false;
        state.input_routing = InputRoutingPreset::default();
        state.set_jack_rate(None);
        apply_song_locate_state(
            &mut state,
            sample_rate,
            wamples,
            write_protected,
            locate_points,
            false,
        )
    };
    reset_holds();
    apply_song_locate_ui(name, id, tracks, write_protected, start, end, locate_points);
}

/// Update song metadata and locate points without resetting recorder controls.
pub fn update_song_locate_points(
    name: &str,
    sample_rate: u32,
    wamples: u32,
    id: u32,
    tracks: u32,
    write_protected: bool,
    locate_points: &[u32],
) {
    let (start, end) = {
        let mut state = recorder();
        let loop_enabled = state.loop_enabled;
        apply_song_locate_state(
            &mut state,
            sample_rate,
            wamples,
            write_protected,
            locate_points,
            loop_enabled,
        )
    };
    apply_song_locate_ui(name, id, tracks, write_protected, start, end, locate_points);
}

pub fn refresh_write_availability() {
    let mut state = recorder();
    state.set_writable(super::write_mode_error().is_none());
    if !state.writable {
        state.set_drive_bytes_per_second(0);
    }
}

/// Clear the selected song from the recorder state.
pub fn clear_song() {
    let mut state = recorder();
    state.sample_rate = 48_000;
    state.set_logical_channels(0);
    state.clear_track_selection();
    reset_arm_history();
    state.set_song_length(0);
    state.seek(0);
    state.stop();
    state.set_loop_enabled(false);
    drop(state);
    *song_display() = SongDisplay::default();
    set_output("recorder_song", "");
    set_locate_points(&[]);
    reset_holds();
    super::fluid_setup::lcd_cancel_timed();
    refresh();
}

/// Start playback.
pub fn play() {
    recorder().play();
    refresh();
}

/// Pause playback.
pub fn pause() {
    recorder().pause();
    refresh();
}

/// Stop playback.
pub fn stop() {
    recorder().stop();
    refresh();
}

/// Left mouse press on the STOP transport button.
///
/// When STOP is latched (right-clicked) this releases the latch; otherwise it
/// performs a normal stop.
pub fn stop_button_press() {
    set_pressed_button(HeldButton::Stop);
    if held_button() == HeldButton::Stop {
        set_held_button(HeldButton::None);
        refresh();
        return;
    }
    send_command(Command::Recorder(RecorderCommand::Stop));
}

/// Left mouse release on the STOP transport button.
pub fn stop_button_release() {
    if pressed_button() == HeldButton::Stop {
        set_pressed_button(HeldButton::None);
        refresh();
    }
}

/// Right mouse press on the STOP transport button: stop and latch STOP so a
/// following REW/FFWD press scrubs instead of jumping five seconds.
pub fn stop_button_right_press() {
    if held_button() == HeldButton::Stop {
        set_held_button(HeldButton::None);
        refresh();
        return;
    }
    set_pressed_button(HeldButton::None);
    send_command(Command::Recorder(RecorderCommand::StopLatch));
}

/// Left mouse press on the REW transport button.
pub fn rewind_button_press() {
    if held_button() == HeldButton::Stop {
        set_pressed_button(HeldButton::Rewind);
        send_command(Command::Recorder(RecorderCommand::ScrubStart(
            ScrubDirection::Backward,
        )));
        return;
    }
    send_command(Command::Recorder(RecorderCommand::Rewind));
}

/// Left mouse release on the REW transport button.
pub fn rewind_button_release() {
    if pressed_button() == HeldButton::Rewind {
        set_pressed_button(HeldButton::None);
        send_command(Command::Recorder(RecorderCommand::ScrubStop));
    }
}

/// Left mouse press on the FFWD transport button.
pub fn fast_forward_button_press() {
    if held_button() == HeldButton::Stop {
        set_pressed_button(HeldButton::FastForward);
        send_command(Command::Recorder(RecorderCommand::ScrubStart(
            ScrubDirection::Forward,
        )));
        return;
    }
    send_command(Command::Recorder(RecorderCommand::FastForward));
}

/// Left mouse release on the FFWD transport button.
pub fn fast_forward_button_release() {
    if pressed_button() == HeldButton::FastForward {
        set_pressed_button(HeldButton::None);
        send_command(Command::Recorder(RecorderCommand::ScrubStop));
    }
}

/// Move the playhead.
pub fn seek(wample: u32) {
    recorder().seek(wample);
    refresh();
}

pub fn rewind() {
    let (rate, position) = {
        let state = recorder();
        (state.sample_rate.max(1), state.position_wample)
    };
    seek(position.saturating_sub(rate.saturating_mul(5)));
}

pub fn fast_forward() {
    let (rate, position) = {
        let state = recorder();
        (state.sample_rate.max(1), state.position_wample)
    };
    seek(position.saturating_add(rate.saturating_mul(5)));
}

/// Enable or disable looping.
pub fn set_loop_enabled(enabled: bool) {
    recorder().set_loop_enabled(enabled);
    refresh();
}

fn update_loop_bounds(start: Option<u32>, end: Option<u32>) {
    let mut state = recorder();
    if let Some(start) = start {
        state.loop_start = start.min(state.song_wamples);
    }
    if let Some(end) = end {
        state.loop_end = end.min(state.song_wamples);
    }
    drop(state);
    refresh();
}

/// Set the loop start point, preserving the end point and enabled flag.
///
/// Points are stored independently so AUTO LOOP can validate the pair when it
/// is pressed; an inverted pair is reported rather than silently reordered.
pub fn set_loop_start(start: u32) {
    update_loop_bounds(Some(start), None);
}

/// Set the loop end point, preserving the start point and enabled flag.
pub fn set_loop_end(end: u32) {
    update_loop_bounds(None, Some(end));
}

/// Return the loop start point.
#[cfg(test)]
pub fn loop_start() -> u32 {
    recorder().loop_start
}

pub fn jog(delta: i32) {
    let (current, length) = {
        let state = recorder();
        (state.position_wample, state.song_wamples)
    };
    let target = i64::from(current)
        .saturating_add(i64::from(delta).saturating_mul(300))
        .clamp(0, i64::from(length)) as u32;
    seek(target);
}

/// Set one track's arm flag.
pub fn set_arm(track: usize, armed: bool) -> Result<(), RecorderError> {
    recorder().set_arm(track, armed)?;
    record_arm_click(track, None);
    refresh();
    Ok(())
}

pub fn toggle_arm(track: usize) -> Result<(), RecorderError> {
    recorder().toggle_arm(track)?;
    record_arm_click(track, None);
    refresh();
    Ok(())
}

pub fn all_channels_armed() -> bool {
    recorder().all_channels_armed()
}

pub fn toggle_track_selected(track: usize) -> Result<bool, RecorderError> {
    let mut state = recorder();
    let selected = state.toggle_track_selected(track)?;
    drop(state);
    refresh();
    Ok(selected)
}

pub fn clear_track_selection() {
    recorder().clear_track_selection();
    refresh();
}

pub fn set_all_armed(armed: bool) {
    let last = {
        let state = recorder();
        (state.logical_channels > 0).then_some(state.logical_channels - 1)
    };
    recorder().set_all_armed(armed);
    if armed {
        *last_arm_track_state() = last;
    }
    *arm_range_marker_state() = None;
    refresh();
}

pub fn set_arm_range(start: usize, end: usize, armed: bool) {
    let (start, end) = (start.min(end), start.max(end));
    recorder().set_arm_range(start, end, armed);
    record_arm_click(end, Some((start, end)));
    refresh();
}

pub fn set_auto_input(enabled: bool) {
    recorder().set_auto_input(enabled);
    refresh();
}

pub fn auto_input() -> bool {
    recorder().auto_input
}

pub fn set_auto_rec(enabled: bool) {
    recorder().set_auto_rec(enabled);
    refresh();
}

pub fn auto_rec() -> bool {
    recorder().auto_rec
}

pub fn set_all_input(enabled: bool) {
    recorder().set_all_input(enabled);
    refresh();
}

pub fn all_input() -> bool {
    recorder().all_input
}

pub fn set_record(enabled: bool) -> Result<(), RecorderError> {
    recorder().set_record(enabled)?;
    refresh();
    Ok(())
}

pub fn set_rehearsal(enabled: bool) {
    recorder().set_rehearsal(enabled);
    refresh();
}

pub fn rehearsal() -> bool {
    recorder().rehearsal
}

pub fn set_punch_enabled(enabled: bool) {
    recorder().set_punch_enabled(enabled);
    refresh();
}

pub fn set_punch_in(wample: u32) {
    recorder().set_punch_in(wample);
    refresh();
}

pub fn set_punch_out(wample: u32) -> bool {
    let accepted = recorder().set_punch_out(wample);
    refresh();
    accepted
}

pub fn set_routing(routing: InputRoutingPreset) {
    recorder().set_routing(routing);
    refresh();
}

/// Return the current transport label.
pub fn transport_label() -> String {
    match recorder().transport {
        TransportState::Stopped => "STOP".to_owned(),
        TransportState::Playing => "PLAY".to_owned(),
        TransportState::Paused => "PAUSE".to_owned(),
        TransportState::Scrubbing => "SCRUB".to_owned(),
    }
}

/// Return the current playhead position.
pub fn position_wample() -> u32 {
    recorder().position_wample
}

/// Return the selected song length.
pub fn song_wamples() -> u32 {
    recorder().song_wamples
}

/// Return whether looping is enabled.
pub fn loop_enabled() -> bool {
    recorder().loop_enabled
}

pub fn peak_mode() -> PeakMode {
    peak_state().mode
}

pub fn peak_track_mode(track: usize) -> PeakMode {
    peak_state()
        .tracks
        .get(track)
        .map_or(PeakMode::default(), |value| value.mode)
}

pub fn peak_hold_decay_pending() -> bool {
    peak_state()
        .tracks
        .iter()
        .any(|track| track.level > 0 && track.mode != PeakMode::Continuous)
}

pub fn cycle_peak_mode() -> PeakMode {
    let mut state = peak_state();
    state.mode = state.mode.next();
    let mode = state.mode;
    for track in &mut state.tracks {
        track.mode = mode;
        reset_peak_track(track);
    }
    mode
}

pub fn clear_peaks() -> PeakMode {
    let mut state = peak_state();
    state.mode = state.mode.next();
    for track in &mut state.tracks {
        reset_peak_track(track);
    }
    state.mode
}

pub fn apply_peak_holds(levels: &[usize]) -> Vec<PeakDisplay> {
    let mut state = peak_state();
    state
        .tracks
        .iter_mut()
        .enumerate()
        .map(|(index, track)| {
            let level = levels.get(index).copied().unwrap_or(0);
            match track.mode {
                PeakMode::NoHold => reset_peak_track(track),
                PeakMode::Momentary => {
                    if track.hold_time > PEAK_MAX_HOLD {
                        reset_peak_track(track);
                    } else {
                        track.hold_time += 1;
                    }
                }
                PeakMode::Continuous => {}
            }
            if level > track.level {
                track.level = level;
                track.hold_time = 0;
            }
            PeakDisplay {
                level,
                peak: track.level,
            }
        })
        .collect()
}

#[cfg(test)]
pub fn reset_peak_state() {
    *peak_state() = PeakState::default();
}

fn timecode_at(position: u32, rate: u32) -> String {
    let rate = rate.max(1);
    let seconds = position / rate;
    let frames = (position % rate) * 30 / rate;
    format!(
        "{:02}:{:02}:{:02}:{:02}",
        seconds / 3600,
        (seconds / 60) % 60,
        seconds % 60,
        frames
    )
}

/// Return the playhead position as an HH:MM:SS:FF timecode string (30 fps).
pub fn timecode() -> String {
    let state = recorder();
    timecode_at(state.position_wample, state.sample_rate)
}

pub fn song_timecode() -> String {
    let state = recorder();
    timecode_at(state.song_wamples, state.sample_rate)
}

fn apply_loop_inputs() {
    let start = super::input_value("recorder_loop_start")
        .parse::<u32>()
        .unwrap_or(0);
    let end = super::input_value("recorder_loop_end")
        .parse::<u32>()
        .unwrap_or(0);
    update_loop_bounds(Some(start), Some(end));
}

fn preview_dialog() {
    let mut chooser = dialog::NativeFileChooser::new(dialog::NativeFileChooserType::BrowseDir);
    if let Some(dir) = crate::settings::last_dir("preview_dir") {
        let _ = chooser.set_directory(&dir);
    }
    match chooser.try_show() {
        Ok(dialog::NativeFileChooserAction::Success) => {
            let directory = chooser.filename();
            if !directory.as_os_str().is_empty() && directory.is_dir() {
                crate::settings::remember_dir("preview_dir", &directory);
                super::render_preview(Path::new(&directory));
            }
        }
        Ok(_) => {}
        Err(error) => set_output(
            "status_message",
            &format!("Cannot open preview directory: {error}"),
        ),
    }
}
