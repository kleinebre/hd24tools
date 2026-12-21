use control::{
    Command, MixdownSelection, MixerCommand, RecorderCommand, RecorderLocatePoint, Snapshot, Tab,
    TrackSelection, TransferSettings, start_socket_server,
};
use fltk::{
    app, button, dialog, enums, frame, group, image, input, menu, output, prelude::*, text,
    valuator, window,
};
#[cfg(jack)]
use hd24_rust::audio_backend::JackBackend;
use hd24_rust::audio_backend::{AudioBackend, AudioBackendError, AudioSource};
use hd24_rust::catalog::{
    CatalogOpenOptions, CatalogOptions, DriveCatalog, ProjectCatalog, SongCatalog,
    last_project_index, last_song_index,
};
use hd24_rust::clipboard::{
    self, Clipboard, ClipboardError, CopyRequest, clear_clipboard as clear_clipboard_file,
};
use hd24_rust::devices::{detect_fst_drives, system_block_devices};
use hd24_rust::format::{FormatParams, create_smart_hd24_image, sectors_for_size};
use hd24_rust::playback::PlaybackRenderer;
use hd24_rust::recorder::TransportState;
use hd24_rust::recording::{DRIVE_FULL_ERROR, RecordingCapture, SharedRecordingSink};
use hd24_rust::{CaptureWriter, FrameRing, RingCaptureSink};
use hd24_rust::{
    CopyFormat, CopyOptions, DEFAULT_SPLIT_BYTES, FadeKind, FrameRate, ImportError,
    ImportListOptions, ImportWarning, ImportWavOptions, LOCATE_EDIT_IN, LOCATE_EDIT_OUT,
    LOCATE_LOOP_END, LOCATE_LOOP_START, LOCATE_POINT_COUNT, LOCATE_PUNCH_IN, LOCATE_PUNCH_OUT,
    LOCATE_SONG_START, MAX_TRACKS, OpenMode, ReplaceError, ReplaceRequest, SPLIT_SIZES,
    SectorSource, SongCopyError, SongCopyRequest, Timecode, TransferController, TransferError,
    TransferProgress, UndoStackSource, WordSwapSource, copy_song,
    copy_to_pc_with_progress as transfer_copy_to_pc, create_project, create_song, delete_project,
    delete_song, erase_track, erase_track_on_source, fade_edit_range_on_source,
    find_orphan_clusters, format_image, import_track_list_with_progress_and_warnings,
    import_wav_to_track_with_warnings, normalize_directory_path, open_undo_stack, plan_copy,
    read_pcm_input_file, read_track_list, recover_orphan_clusters, recover_song_from_power_failure,
    replace_clipboard_on_source_with_progress, reverse_edit_range_on_source, save_drive_image,
    save_header_file, set_last_project, set_last_song, set_project_name, set_song_length,
    set_song_name, set_song_sample_rate, set_song_track_slip, set_song_write_protected,
    set_volume_name, sort_project_songs, stripe_smpte_track,
    stripe_smpte_track_with_timecode_on_source,
};

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

const USAGE: &str = "\
Usage: hd24connect [--dev=<path> | <path>] [--force] [--header=<path>]

  --dev=<path>       drive device, drive image, or smart image
                     (omitted: first detected drive, else last used image)
  --force            accept a source with invalid HD24 metadata
  --header=<path>    overlay a header file on the selected source
   --audio-backend=<auto|null|portaudio|jack>
                        choose the playback backend; auto tries JACK, falls
                        back to PortAudio if JACK cannot start, and re-detects
                        on Stop (Linux)

  --control-socket=<path>
                     listen for UI control commands on a Unix socket
  -h, --help         show this help
 ";

const READ_ONLY_WRITE_MESSAGE: &str = "\
HD24tools cannot write to your drive because it is\n\
currently running in read-only mode.\n\
If you wish to write to the drive anyway, please\n\
select the Drive tab and switch the 'Drive Safety'\n\
radio button to read/write mode.";
const RECOVERY_WRITE_MESSAGE: &str = "\
HD24tools cannot write to the selected drive while\n\
recovery mode is active. Metadata edits are limited\n\
to the header file and ordinary drive writes are disabled.";
const INVALID_IMAGE_MESSAGE: &str = "\
File does not appear to be a valid HD24 device image.\n\
Do you want to try using it anyway?\n\
Warning: Choosing 'Yes' may result in\n\
crashes and other unpredictable behavior.";
const INVALID_DEVICE_MESSAGE: &str = "\
Device does not appear to be a valid HD24 device.\n\
Do you want to try using it anyway?\n\
Warning: Choosing 'Yes' may result in\n\
crashes and other unpredictable behavior.";
const LOAD_HEADER_QUESTION: &str = "Do you want to load a header file?";
const LOAD_HEADER_FAILURE_MESSAGE: &str = "\
Couldn't load headerfile. Possible causes: \n\
- Most likely you haven't selected a device or drive image yet.\n\
- Maybe you have no read access to the file.";
const CREATE_HEADER_OVERWRITE_MESSAGE: &str =
    "A file with this name already exists. Do you wish to overwrite it?";
const CREATE_HEADER_SUCCESS_MESSAGE: &str = "Header file created successfully.";
const CREATE_HEADER_FAILURE_MESSAGE: &str =
    "Could not write header file. Access denied? Disk full?";
const RECOVER_FIRST_SELECT_MESSAGE: &str = "First select the song to recover.";
const RECOVER_HEADER_FAILURE_MESSAGE: &str =
    "Couldn't create a temporary header file, cannot continue. Sorry.";
const CANNOT_OPEN_DEVICE_IMAGE_MESSAGE: &str = "Cannot open HD24 device image.";
const CANNOT_OPEN_DEVICE_MESSAGE: &str = "Cannot open HD24 device. Access denied?";
const GENERATE_OVERWRITE_PROMPT: &str = "This will overwrite the selected tracks, continue?";

const RATE_CHOICES: [u32; 4] = [44_100, 48_000, 88_200, 96_000];
const TRACK_CHOICES: [u32; 6] = [2, 6, 8, 12, 16, 24];
const SPLIT_LABELS: [&str; 7] = [
    "650 MB (74 minute CD)",
    "700 MB (80 minute CD)",
    "1 GiB (Recommended for wave editors)",
    "2 GiB (Max. legal WAV size)",
    "4 GiB (Max. 32-bit limit)",
    "4.7 GB (DVD size)",
    "User defined, specify -->",
];
const USER_SPLIT_INDEX: i32 = 6;
static PRINT_SEQUENCE: AtomicU64 = AtomicU64::new(0);
static PLAYBACK_TIMER_WAS_ACTIVE: AtomicBool = AtomicBool::new(false);
const REPORT_ISSUE_TEXT: &str = "\
No warranty of any kind is given on this program.\n\n\
Please raise bug reports and feature requests in the\n\
GitHub repository at:\n\n\
https://github.com/kleinebre/hd24tools/issues";
const CREDITS_TEXT: &str = "\
Extra Special thanks go out to: \n\n\
Randy Bryant for trusting me to use his Mac\n\
Mike Crute for hosting and builder support\n\
Cabbage for building various Mac package installers\n\
Edward van Westerlaak for Windows and Mac/OSX beta testing, hardware support and suggestions\n\
Erik de Castro Lopo and other contributors for libsndfile\n\
Ross Bencina, Phil Burk, Bjorn Roche and other contributors for the portaudio library\n\
Bill Spitzak and others for the Fast Light Toolkit\n\
Sveinn Kjartansson for providing the means for high sample rate support\n\n\
Special thanks go out to the Yahoo Groups HD24 community\n\
for additional beta testing, suggestions and general encouragement.\n\n";

const DRIVE_COUNT: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
struct DriveSource {
    path: PathBuf,
    header_path: Option<PathBuf>,
    force: bool,
}

impl DriveSource {
    fn from_catalog(catalog: &DriveCatalog) -> Self {
        Self {
            path: catalog.path.clone(),
            header_path: catalog.header_path.clone(),
            force: catalog.forced,
        }
    }

    fn from_path(path: PathBuf) -> Self {
        Self {
            path,
            header_path: None,
            force: false,
        }
    }

    fn open_options(&self) -> CatalogOpenOptions {
        CatalogOpenOptions {
            mode: selected_open_mode(),
            header_path: self.header_path.clone(),
            force: self.force,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct DriveSet {
    sources: [Option<DriveSource>; DRIVE_COUNT],
    active: Option<usize>,
}

static CURRENT_CATALOG: OnceLock<Mutex<Option<DriveCatalog>>> = OnceLock::new();
static CURRENT_DRIVES: OnceLock<Mutex<DriveSet>> = OnceLock::new();
static CURRENT_SNAPSHOT: OnceLock<Mutex<Snapshot>> = OnceLock::new();
static TRANSFER_SETTINGS: OnceLock<Mutex<TransferSettings>> = OnceLock::new();
static TRANSFER_RUN: OnceLock<Mutex<TransferRunState>> = OnceLock::new();
static ACTIVE_TRANSFER: OnceLock<Mutex<Option<TransferController>>> = OnceLock::new();
static PLAYBACK: OnceLock<Mutex<Option<PlaybackSession>>> = OnceLock::new();
static RECORDING_CAPTURE: OnceLock<Mutex<Arc<Mutex<Option<RecordingCapture>>>>> = OnceLock::new();
static PENDING_TRACK_SLIPS: OnceLock<Mutex<HashMap<PendingSlipKey, i32>>> = OnceLock::new();
static QUIT_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static QUIT_PROMPT_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static AUDIO_BACKEND_KIND: OnceLock<AudioBackendKind> = OnceLock::new();
static UNDO_STATE: OnceLock<Mutex<Option<GuiUndoState>>> = OnceLock::new();

type GuiUndoStack = UndoStackSource<Box<dyn SectorSource>>;

struct GuiUndoState {
    path: PathBuf,
    stack: GuiUndoStack,
}

#[derive(Clone, Debug, Default)]
struct TransferRunState {
    label: String,
    running: bool,
    percent: u32,
    cancelled: bool,
}

struct PlaybackSession {
    backend: Box<dyn AudioBackend>,
    renderer: Arc<Mutex<PlaybackRenderer>>,
    name: &'static str,
    kind: AudioBackendKind,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct PendingSlipKey {
    path: PathBuf,
    project: usize,
    song: usize,
    track: usize,
}

fn playback_sessions() -> MutexGuard<'static, Option<PlaybackSession>> {
    let mutex = PLAYBACK.get_or_init(|| Mutex::new(None));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn recording_capture_slot() -> MutexGuard<'static, Arc<Mutex<Option<RecordingCapture>>>> {
    let mutex = RECORDING_CAPTURE.get_or_init(|| Mutex::new(Arc::new(Mutex::new(None))));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn recording_capture_lock<'a>(
    slot: &'a Arc<Mutex<Option<RecordingCapture>>>,
) -> MutexGuard<'a, Option<RecordingCapture>> {
    match slot.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn take_recording_capture() -> Option<RecordingCapture> {
    let slot = recording_capture_slot().clone();
    recording_capture_lock(&slot).take()
}

/// Bytes allocated to new audio blocks by the active recording take.
pub(crate) fn recording_free_bytes_used() -> u64 {
    let slot = recording_capture_slot().clone();
    let capture = recording_capture_lock(&slot);
    capture
        .as_ref()
        .map_or(0, RecordingCapture::free_bytes_used)
}

fn stop_renderer_capture_writer() {
    let sessions = playback_sessions();
    let Some(session) = sessions.as_ref() else {
        return;
    };
    let Ok(mut renderer) = renderer_lock(session) else {
        return;
    };
    renderer.stop_capture_writer();
}

fn discard_recording_capture() {
    stop_renderer_capture_writer();
    if let Some(capture) = take_recording_capture() {
        capture.cancel();
    }
}

fn finalize_recording_capture(final_wamples: u32) {
    stop_renderer_capture_writer();
    let Some(mut capture) = take_recording_capture() else {
        return;
    };
    if !capture.has_writes() {
        capture.cancel();
        return;
    }
    if let Some(error) = capture.take_error()
        && error != DRIVE_FULL_ERROR
    {
        capture.cancel();
        set_output("status_message", &format!("Recording write error: {error}"));
        update_snapshot();
        return;
    }
    match capture.commit(final_wamples) {
        Ok(commit) => {
            let sample_rate = recorder::state().sample_rate.max(1);
            let duration =
                hd24_rust::catalog::format_wamples_timecode(commit.final_wamples, sample_rate);
            set_output(
                "status_message",
                &format!(
                    "Recording committed: {} ({} clusters)",
                    duration,
                    commit.used_clusters.len()
                ),
            );
            if let Some(catalog) = stored_catalog() {
                refresh_catalog(&catalog.path);
            }
            update_snapshot();
        }
        Err(error) => {
            set_output(
                "status_message",
                &format!("Recording commit failed: {error}"),
            );
            update_snapshot();
        }
    }
}

fn pending_slips() -> MutexGuard<'static, HashMap<PendingSlipKey, i32>> {
    let mutex = PENDING_TRACK_SLIPS.get_or_init(|| Mutex::new(HashMap::new()));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn pending_slip_snapshot() -> HashMap<PendingSlipKey, i32> {
    pending_slips().clone()
}

fn pending_track_slip(path: &Path, project: usize, song: usize, track: usize) -> Option<i32> {
    let key = PendingSlipKey {
        path: path.to_path_buf(),
        project,
        song,
        track,
    };
    pending_slips().get(&key).copied()
}

fn queue_pending_track_slip(path: &Path, project: usize, song: usize, track: usize, samples: i32) {
    let key = PendingSlipKey {
        path: path.to_path_buf(),
        project,
        song,
        track,
    };
    pending_slips().insert(key, samples);
}

fn effective_track_slips(path: &Path, project: usize, song: usize, stored: &[i32]) -> Vec<i32> {
    let mut slips = stored.to_vec();
    let pending = pending_slip_snapshot();
    for (key, samples) in pending {
        if key.path == path
            && key.project == project
            && key.song == song
            && let Some(slip) = slips.get_mut(key.track)
        {
            *slip = samples;
        }
    }
    slips
}

fn flush_pending_track_slips() {
    let entries: Vec<(PendingSlipKey, i32)> = pending_slip_snapshot().into_iter().collect();
    let mut written = Vec::new();
    let mut errors = Vec::new();
    for (key, samples) in entries {
        match set_song_track_slip(&key.path, key.project, key.song, key.track, samples) {
            Ok(_) => written.push(key),
            Err(error) => errors.push(format!("track {}: {error}", key.track + 1)),
        }
    }
    if errors.is_empty() && written.is_empty() {
        return;
    }
    let mut paths = Vec::new();
    {
        let mut pending = pending_slips();
        for key in &written {
            pending.remove(key);
            if !paths.contains(&key.path) {
                paths.push(key.path.clone());
            }
        }
    }
    for path in paths {
        refresh_catalog(&path);
    }
    if errors.is_empty() {
        return;
    }
    set_output(
        "status_message",
        &format!("Cannot save track slips: {}", errors.join("; ")),
    );
    update_snapshot();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AudioBackendKind {
    Auto,
    Null,
    PortAudio,
    #[cfg(jack)]
    Jack,
}

impl Default for AudioBackendKind {
    #[cfg(test)]
    fn default() -> Self {
        Self::Null
    }

    #[cfg(all(not(test), jack))]
    fn default() -> Self {
        Self::Auto
    }

    #[cfg(all(not(test), not(jack)))]
    fn default() -> Self {
        Self::PortAudio
    }
}

fn parse_audio_backend(value: &str) -> Result<AudioBackendKind, String> {
    match value {
        "auto" => Ok(AudioBackendKind::Auto),
        "null" => Ok(AudioBackendKind::Null),
        "portaudio" => Ok(AudioBackendKind::PortAudio),
        #[cfg(jack)]
        "jack" => Ok(AudioBackendKind::Jack),
        #[cfg(not(jack))]
        "jack" => Err("JACK support is only available on Linux".to_owned()),
        other => Err(format!("unknown audio backend: {other}")),
    }
}

fn jack_available() -> bool {
    #[cfg(jack)]
    {
        let mut backend = JackBackend::new();
        backend.is_available()
    }
    #[cfg(not(jack))]
    {
        false
    }
}

fn choose_auto_backend(jack_available: bool) -> AudioBackendKind {
    #[cfg(jack)]
    if jack_available {
        return AudioBackendKind::Jack;
    }
    #[cfg(not(jack))]
    let _ = jack_available;
    AudioBackendKind::PortAudio
}

fn backend_kind_after_stop(
    current: Option<AudioBackendKind>,
    requested: AudioBackendKind,
    jack_available: bool,
) -> Option<AudioBackendKind> {
    match requested {
        AudioBackendKind::Auto => {
            let next = choose_auto_backend(jack_available);
            if is_jack(next) {
                return Some(next);
            }
            if matches!(current, Some(AudioBackendKind::PortAudio)) {
                return Some(AudioBackendKind::PortAudio);
            }
            None
        }
        AudioBackendKind::Null => None,
        AudioBackendKind::PortAudio => Some(AudioBackendKind::PortAudio),
        #[cfg(jack)]
        AudioBackendKind::Jack => jack_available.then_some(AudioBackendKind::Jack),
    }
}

fn is_jack(kind: AudioBackendKind) -> bool {
    #[cfg(jack)]
    {
        kind == AudioBackendKind::Jack
    }
    #[cfg(not(jack))]
    {
        let _ = kind;
        false
    }
}

fn audio_backend_for(kind: AudioBackendKind) -> Box<dyn AudioBackend> {
    match kind {
        AudioBackendKind::Auto => audio_backend_for(choose_auto_backend(jack_available())),
        AudioBackendKind::Null => Box::new(hd24_rust::audio_backend::NullAudioBackend::new()),
        AudioBackendKind::PortAudio => Box::new(hd24_rust::audio_backend::PortAudioBackend::new()),
        #[cfg(jack)]
        AudioBackendKind::Jack => Box::new(JackBackend::new()),
    }
}

struct StartedBackend {
    backend: Box<dyn AudioBackend>,
    name: &'static str,
    kind: AudioBackendKind,
}

fn backend_candidates_for(
    requested: AudioBackendKind,
    jack_available: bool,
) -> Vec<AudioBackendKind> {
    if requested != AudioBackendKind::Auto {
        return vec![requested];
    }
    let preferred = choose_auto_backend(jack_available);
    #[cfg(jack)]
    if is_jack(preferred) {
        return vec![preferred, AudioBackendKind::PortAudio];
    }
    vec![preferred]
}

fn start_backend_candidates<F>(
    candidates: &[AudioBackendKind],
    sample_rate: u32,
    source: Arc<Mutex<dyn AudioSource>>,
    mut create: F,
) -> Result<StartedBackend, AudioBackendError>
where
    F: FnMut(AudioBackendKind) -> Box<dyn AudioBackend>,
{
    let mut last_error = AudioBackendError::Unavailable;
    for &kind in candidates {
        let mut backend = create(kind);
        let start_rate = if is_jack(kind) { 0 } else { sample_rate };
        match backend.start(start_rate, source.clone()) {
            Ok(()) => {
                let name = backend.name();
                return Ok(StartedBackend {
                    backend,
                    name,
                    kind,
                });
            }
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

fn prepare_playback_backend<F>(
    candidates: &[AudioBackendKind],
    sample_rate: u32,
    start_frame: u32,
    source: Arc<Mutex<dyn AudioSource>>,
    create: F,
) -> Result<StartedBackend, AudioBackendError>
where
    F: FnMut(AudioBackendKind) -> Box<dyn AudioBackend>,
{
    let mut started = start_backend_candidates(candidates, sample_rate, source, create)?;
    if !is_jack(started.kind) {
        return Ok(started);
    }
    if let Err(error) = started.backend.locate(start_frame) {
        let _ = started.backend.stop();
        return Err(error);
    }
    if let Err(error) = started.backend.set_transport(true) {
        let _ = started.backend.stop();
        return Err(error);
    }
    Ok(started)
}

#[cfg(test)]
fn audio_backend() -> Box<dyn AudioBackend> {
    let kind = AUDIO_BACKEND_KIND.get().copied().unwrap_or_default();
    audio_backend_for(kind)
}

fn requested_audio_backend() -> AudioBackendKind {
    AUDIO_BACKEND_KIND.get().copied().unwrap_or_default()
}

fn playback_is_running() -> bool {
    match playback_sessions().as_ref() {
        Some(session) => session.backend.is_running(),
        None => false,
    }
}

fn playback_status() -> (String, bool) {
    match playback_sessions().as_ref() {
        Some(session) => (session.name.to_owned(), session.backend.is_running()),
        None => ("none".to_owned(), false),
    }
}

fn playback_is_playing() -> bool {
    let sessions = playback_sessions();
    let Some(session) = sessions.as_ref() else {
        return false;
    };
    let Ok(renderer) = renderer_lock(session) else {
        return false;
    };
    renderer.recorder().transport == TransportState::Playing
}

fn playback_is_active() -> bool {
    playback_is_running()
        && playback_renderer_state().is_some_and(|state| state.transport != TransportState::Stopped)
}

fn recording_is_active() -> bool {
    recorder::state().recording || playback_renderer_state().is_some_and(|state| state.recording)
}

fn recorder_is_idle() -> bool {
    recorder::state().transport == TransportState::Stopped
        && !recording_is_active()
        && !playback_is_active()
}

fn stop_renderer(session: &PlaybackSession) {
    let Ok(mut renderer) = renderer_lock(session) else {
        return;
    };
    renderer.drain_capture();
    let mut state = renderer.recorder();
    state.stop();
    renderer.set_recorder_state(state);
}

fn start_jack_session(
    renderer: Arc<Mutex<PlaybackRenderer>>,
) -> Result<Option<PlaybackSession>, AudioBackendError> {
    #[cfg(jack)]
    {
        let mut backend = JackBackend::new();
        backend.start(0, renderer.clone())?;
        backend.set_transport(false)?;
        Ok(Some(PlaybackSession {
            backend: Box::new(backend),
            renderer,
            name: "jack",
            kind: AudioBackendKind::Jack,
        }))
    }
    #[cfg(not(jack))]
    {
        let _ = renderer;
        Ok(None)
    }
}

fn install_jack_session_after_stop(
    renderer: Arc<Mutex<PlaybackRenderer>>,
    requested: AudioBackendKind,
) -> Result<(), AudioBackendError> {
    match start_jack_session(renderer) {
        Ok(Some(session)) => {
            *playback_sessions() = Some(session);
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(_error) if requested == AudioBackendKind::Auto => Ok(()),
        Err(error) => Err(error),
    }
}

fn playback_stop() -> Result<(), AudioBackendError> {
    let final_wamples = playback_renderer_state()
        .map(|state| state.position_wample)
        .unwrap_or_else(recorder::position_wample);
    let preserved = recorder::state();
    let result = playback_stop_inner();
    finalize_recording_capture(final_wamples);
    flush_pending_track_slips();
    let _ = take_playback_realtime_error();
    recorder::restore_user_state(&preserved);
    refresh_edit_menu();
    result
}

fn playback_stop_inner() -> Result<(), AudioBackendError> {
    let available = jack_available();
    let requested = requested_audio_backend();
    let Some(mut session) = playback_sessions().take() else {
        if backend_kind_after_stop(None, requested, available).is_some_and(is_jack) {
            let renderer = Arc::new(Mutex::new(PlaybackRenderer::idle()));
            install_jack_session_after_stop(renderer, requested)?;
        }
        return Ok(());
    };
    stop_renderer(&session);
    let keep = backend_kind_after_stop(Some(session.kind), requested, available);
    if keep == Some(session.kind) {
        if is_jack(session.kind) {
            session.backend.set_transport(false)?;
        }
        *playback_sessions() = Some(session);
        return Ok(());
    }
    if let Some(next) = keep {
        session.backend.stop()?;
        if is_jack(next) {
            let renderer = session.renderer.clone();
            install_jack_session_after_stop(renderer, requested)?;
        }
        return Ok(());
    }
    session.backend.stop()
}

static CLIPBOARD_STATE: OnceLock<Mutex<Option<Clipboard>>> = OnceLock::new();

fn clipboard_state() -> MutexGuard<'static, Option<Clipboard>> {
    let mutex = CLIPBOARD_STATE.get_or_init(|| Mutex::new(None));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn set_clipboard(entry: Clipboard) {
    *clipboard_state() = Some(entry);
}

fn transfer_run_state() -> MutexGuard<'static, TransferRunState> {
    let mutex = TRANSFER_RUN.get_or_init(|| Mutex::new(TransferRunState::default()));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn active_transfer_controller() -> MutexGuard<'static, Option<TransferController>> {
    let mutex = ACTIVE_TRANSFER.get_or_init(|| Mutex::new(None));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn set_transfer_cancel_visible(visible: bool) {
    let Some(mut widget) = app::widget_from_id::<button::Button>("transfer_cancel") else {
        return;
    };
    if visible {
        widget.show();
        return;
    }
    widget.hide();
}

fn begin_transfer(label: &str) -> TransferController {
    if playback_renderer_state().is_some_and(|state| {
        state.transport == hd24_rust::recorder::TransportState::Playing || state.recording
    }) {
        let _ = playback_stop();
        recorder::stop();
        set_output("status_message", "Stopped playback for transfer");
    }
    let controller = TransferController::new();
    let mut state = transfer_run_state();
    *state = TransferRunState {
        label: label.to_owned(),
        running: true,
        percent: 0,
        cancelled: false,
    };
    drop(state);
    *active_transfer_controller() = Some(controller.clone());
    set_button_active("copy_transfer", false);
    set_button_active("to_hd24_transfer", false);
    set_transfer_cancel_visible(true);
    update_snapshot();
    controller
}

fn end_transfer() {
    transfer_run_state().running = false;
    *active_transfer_controller() = None;
    set_button_active("copy_transfer", true);
    set_button_active("to_hd24_transfer", true);
    set_transfer_cancel_visible(false);
    update_snapshot();
}

fn report_transfer_progress(progress: &TransferProgress) {
    let percent = progress.percent();
    let label = {
        let mut state = transfer_run_state();
        state.percent = percent;
        state.label.clone()
    };
    set_output("status_message", &format!("{label}: {percent}%"));
    update_snapshot();
    app::check();
}

fn dismount_label(index: usize) -> String {
    format!("Dismount HD {}", index.saturating_add(1))
}

fn report_dismount_progress(label: &str, percent: u8) {
    set_output("status_message", &format!("{label}: {percent}%"));
    fluid_setup::lcd_show_progress(label, percent);
    update_snapshot();
    app::flush();
}

fn report_dismount_ready() {
    set_output("status_message", "Ready");
    fluid_setup::lcd_restore_song_info();
    update_snapshot();
}

fn request_transfer_cancel() {
    let controller = active_transfer_controller().clone();
    if let Some(controller) = controller {
        controller.cancel();
    }
}

fn cancel_active_transfer() {
    request_transfer_cancel();
    transfer_run_state().cancelled = true;
    set_output("status_message", "Transfer cancelled");
    update_snapshot();
}

fn renderer_lock<'a>(
    session: &'a PlaybackSession,
) -> Result<MutexGuard<'a, PlaybackRenderer>, AudioBackendError> {
    session
        .renderer
        .lock()
        .map_err(|_| AudioBackendError::LockPoisoned)
}

fn replace_session_renderer(
    session: &PlaybackSession,
    renderer: &Arc<Mutex<PlaybackRenderer>>,
) -> Result<(), AudioBackendError> {
    let Ok(mut incoming) = renderer.lock() else {
        return Err(AudioBackendError::LockPoisoned);
    };
    let mut current = renderer_lock(session)?;
    *current = std::mem::replace(&mut *incoming, PlaybackRenderer::idle());
    Ok(())
}

fn open_playback_renderer(
    path: &Path,
    project: usize,
    song: usize,
) -> Result<PlaybackRenderer, String> {
    discard_recording_capture();
    let forked = {
        let mut state = undo_state();
        state
            .as_mut()
            .filter(|entry| entry.path == path)
            .map(|entry| hd24_rust::fork_undo_stack(path, OpenMode::ReadOnly, &mut entry.stack))
    };
    let mut renderer = match forked {
        Some(Ok(stack)) => PlaybackRenderer::open_with_source(stack, project, song)
            .map_err(|error| error.to_string())?,
        Some(Err(error)) => return Err(error.to_string()),
        None => PlaybackRenderer::open(path, project, song).map_err(|error| error.to_string())?,
    };
    match RecordingCapture::open(path, project, song) {
        Ok(capture) => {
            let slot = Arc::new(Mutex::new(Some(capture)));
            let sink = Arc::new(Mutex::new(SharedRecordingSink::new(slot.clone())));
            let ring = FrameRing::try_new(
                131072,
                hd24_rust::CapturedWample {
                    wample: 0,
                    track: 0,
                    sample: 0,
                },
            )
            .ok_or_else(|| "cannot create capture ring".to_owned())?;
            let (ring_sink, consumer) = RingCaptureSink::from_ring(ring);
            let writer = CaptureWriter::spawn(
                consumer,
                sink,
                ring_sink.flush_signal(),
                ring_sink.locate_edits(),
            );
            renderer.set_capture_sink_with_writer(Box::new(ring_sink), writer);
            *recording_capture_slot() = slot;
        }
        Err(_) => {
            *recording_capture_slot() = Arc::new(Mutex::new(None));
        }
    }
    Ok(renderer)
}

fn reload_playback_renderer(
    path: &Path,
    project: usize,
    song: usize,
    slips: &[i32],
) -> Result<(), String> {
    let mut renderer = open_playback_renderer(path, project, song)?;
    renderer.enable_playback_prefetch(4096);
    for (track, samples) in slips.iter().enumerate() {
        renderer.set_track_slip(track, *samples);
    }
    let sessions = playback_sessions();
    let Some(session) = sessions.as_ref() else {
        return Ok(());
    };
    let state = renderer_lock(session)
        .map_err(|error| error.to_string())?
        .recorder();
    renderer.set_recorder_state(state);
    renderer.set_mixer(mixer::state());
    let incoming = Arc::new(Mutex::new(renderer));
    replace_session_renderer(session, &incoming).map_err(|error| error.to_string())
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PunchTransitions {
    started: bool,
    stopped: bool,
}

fn punch_transitions(
    renderer_state: &hd24_rust::RecorderState,
    ui: &hd24_rust::RecorderState,
    preserve_playback: bool,
) -> PunchTransitions {
    PunchTransitions {
        started: preserve_playback
            && !renderer_state.record_ready
            && ui.record_ready
            && !ui.auto_rec,
        stopped: preserve_playback && renderer_state.recording && !ui.recording && !ui.auto_rec,
    }
}

fn recorder_state_from_ui(
    renderer: &PlaybackRenderer,
    preserve_playback: bool,
) -> hd24_rust::RecorderState {
    let ui = recorder::state();
    let mut state = renderer.recorder();
    let renderer_position = state.position_wample;
    let renderer_transport = state.transport;
    let renderer_song_wamples = state.song_wamples;
    let renderer_sample_rate = state.sample_rate;
    let punches = punch_transitions(&state, &ui, preserve_playback);
    if !preserve_playback {
        state.song_wamples = ui.song_wamples;
        state.sample_rate = ui.sample_rate.max(1);
        state.position_wample = ui.position_wample.min(state.song_wamples);
        state.transport = ui.transport;
    }
    state.copy_capture_controls_from(&ui);
    if preserve_playback {
        state.position_wample = renderer_position;
        state.transport = renderer_transport;
        state.song_wamples = renderer_song_wamples;
        state.sample_rate = renderer_sample_rate;
        if punches.started {
            state.punch_in_wample = renderer_position;
        }
        if punches.stopped {
            state.punch_out_wample = renderer_position;
        }
    }
    state
}

fn renderer_state_from_ui(renderer: &PlaybackRenderer) -> hd24_rust::RecorderState {
    recorder_state_from_ui(renderer, false)
}

fn renderer_controls_from_ui(renderer: &PlaybackRenderer) -> hd24_rust::RecorderState {
    recorder_state_from_ui(renderer, true)
}

fn apply_playback_backend_rate(session: &PlaybackSession) {
    let rate = session.backend.sample_rate();
    let Ok(mut renderer) = renderer_lock(session) else {
        return;
    };
    let mut state = renderer.recorder();
    state.set_jack_rate(rate);
    renderer.set_recorder_state(state);
    let mut ui = recorder::state();
    ui.set_jack_rate(rate);
    recorder::apply_state(ui);
}

fn playback_start() {
    if transfer_run_state().running {
        set_output("status_message", "Transfer in progress");
        return;
    }
    let state = recorder::state();
    if state.record_ready && !state.any_armed() {
        fluid_setup::lcd_show_no_tracks_armed();
        return;
    }
    recorder::play();
    refresh_edit_menu();
    if playback_is_playing() {
        playback_sync_recorder();
        return;
    }
    let Some(catalog) = stored_catalog() else {
        set_output("status_message", "No drive selected");
        return;
    };
    let project = choice_value("project_name").max(0) as usize + 1;
    let song = choice_value("song_name");
    if song <= 0 {
        set_output("status_message", "No song selected");
        return;
    }

    let mut renderer = match open_playback_renderer(&catalog.path, project, song as usize) {
        Ok(renderer) => renderer,
        Err(error) => {
            set_output("status_message", &format!("Cannot open playback: {error}"));
            return;
        }
    };
    let mut state = renderer_state_from_ui(&renderer);
    state.play();
    let start_frame = state.position_wample;
    renderer.set_recorder_state(state);
    renderer.set_mixer(mixer::state());
    let sample_rate = renderer.output_rate();
    let renderer = Arc::new(Mutex::new(renderer));

    let requested = requested_audio_backend();
    let available = jack_available();
    let reuse_jack = should_reuse_jack_session(requested, playback_sessions().as_ref(), available);
    if reuse_jack && let Some(session) = playback_sessions().as_mut() {
        if let Err(error) = replace_session_renderer(session, &renderer) {
            set_output(
                "status_message",
                &format!("Cannot reload playback: {error}"),
            );
            return;
        }
        if let Err(error) = session.backend.locate(start_frame) {
            set_output(
                "status_message",
                &format!("Cannot seek JACK transport: {error}"),
            );
            return;
        }
        if let Err(error) = session.backend.set_transport(true) {
            set_output(
                "status_message",
                &format!("Cannot start JACK transport: {error}"),
            );
            return;
        }
        apply_playback_backend_rate(session);
        let name = session.name;
        set_output("status_message", &format!("Playing through {name}"));
        return;
    }

    if let Some(mut session) = playback_sessions().take() {
        let _ = session.backend.stop();
    }
    let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
    let candidates = backend_candidates_for(requested, available);
    let StartedBackend {
        backend,
        name,
        kind,
    } = match prepare_playback_backend(
        &candidates,
        sample_rate,
        start_frame,
        source,
        audio_backend_for,
    ) {
        Ok(started) => started,
        Err(error) => {
            set_output("status_message", &format!("Cannot start playback: {error}"));
            return;
        }
    };
    *playback_sessions() = Some(PlaybackSession {
        backend,
        renderer,
        name,
        kind,
    });
    if let Some(session) = playback_sessions().as_ref() {
        apply_playback_backend_rate(session);
    }
    set_output("status_message", &format!("Playing through {name}"));
}

fn should_reuse_jack_session(
    requested: AudioBackendKind,
    session: Option<&PlaybackSession>,
    jack_available: bool,
) -> bool {
    let Some(session) = session else {
        return false;
    };
    if !is_jack(session.kind) || !session.backend.is_running() {
        return false;
    }
    match requested {
        AudioBackendKind::Auto => jack_available,
        AudioBackendKind::Null | AudioBackendKind::PortAudio => false,
        #[cfg(jack)]
        AudioBackendKind::Jack => true,
    }
}

fn should_sync_stopped_meters(session: Option<&PlaybackSession>) -> bool {
    let Some(session) = session else {
        return false;
    };
    if !session.backend.is_running() {
        return false;
    }
    let Ok(renderer) = renderer_lock(session) else {
        return false;
    };
    let state = renderer.recorder();
    if state.transport != TransportState::Stopped {
        return false;
    }
    if state.all_input {
        return true;
    }
    state
        .armed
        .iter()
        .enumerate()
        .any(|(track, _)| state.is_track_monitoring_input(track))
}

fn playback_pause() {
    let mut sessions = playback_sessions();
    let Some(session) = sessions.as_mut() else {
        return;
    };
    let Ok(mut renderer) = renderer_lock(session) else {
        return;
    };
    let mut state = renderer.recorder();
    state.pause();
    renderer.set_recorder_state(state);
    drop(renderer);
    if is_jack(session.kind) {
        let _ = session.backend.set_transport(false);
    }
    refresh_edit_menu();
}

fn playback_seek(wample: u32) {
    let mut sessions = playback_sessions();
    let Some(session) = sessions.as_mut() else {
        return;
    };
    let Ok(mut renderer) = renderer_lock(session) else {
        return;
    };
    let mut state = renderer.recorder();
    state.seek(wample);
    let seek_frame = state.position_wample;
    renderer.set_recorder_state(state);
    drop(renderer);
    if is_jack(session.kind) {
        let _ = session.backend.locate(seek_frame);
    }
}

fn ensure_playback_session() -> bool {
    if playback_sessions()
        .as_ref()
        .is_some_and(|session| session.backend.is_running())
    {
        return true;
    }
    let Some(catalog) = stored_catalog() else {
        return false;
    };
    if catalog.path.as_os_str().is_empty() {
        return false;
    }
    let project = choice_value("project_name").max(0) as usize + 1;
    let song = choice_value("song_name");
    if song <= 0 {
        return false;
    }
    let Ok(mut renderer) = open_playback_renderer(&catalog.path, project, song as usize) else {
        return false;
    };
    let mut state = renderer_state_from_ui(&renderer);
    state.stop();
    state.seek(recorder::position_wample());
    renderer.set_recorder_state(state);
    renderer.set_mixer(mixer::state());
    let sample_rate = renderer.output_rate();
    let renderer = Arc::new(Mutex::new(renderer));
    let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
    let candidates = backend_candidates_for(requested_audio_backend(), jack_available());
    let Ok(started) = start_backend_candidates(&candidates, sample_rate, source, audio_backend_for)
    else {
        return false;
    };
    *playback_sessions() = Some(PlaybackSession {
        backend: started.backend,
        renderer,
        name: started.name,
        kind: started.kind,
    });
    true
}

fn playback_scrub_start(direction: hd24_rust::ScrubDirection) {
    if !ensure_playback_session() {
        return;
    }
    let sessions = playback_sessions();
    let Some(session) = sessions.as_ref() else {
        return;
    };
    let Ok(mut renderer) = renderer_lock(session) else {
        return;
    };
    if renderer.recorder().transport == TransportState::Playing {
        return;
    }
    renderer.start_scrub(direction);
    recorder::apply_state(renderer.recorder());
}

fn playback_scrub_stop() {
    let sessions = playback_sessions();
    let Some(session) = sessions.as_ref() else {
        return;
    };
    let Ok(mut renderer) = renderer_lock(session) else {
        return;
    };
    renderer.stop_scrub();
    recorder::apply_state(renderer.recorder());
}

fn playback_sync_recorder() {
    let (capture_error, playback_error) = {
        let sessions = playback_sessions();
        let Some(session) = sessions.as_ref() else {
            return;
        };
        let Ok(mut renderer) = renderer_lock(session) else {
            return;
        };
        let (punches, position) = {
            let state = renderer.recorder();
            (
                punch_transitions(&state, &recorder::state(), true),
                state.position_wample,
            )
        };
        if punches.started {
            renderer.stage_locate_edit(LOCATE_PUNCH_IN, position);
        }
        if punches.stopped {
            renderer.stage_locate_edit(LOCATE_PUNCH_OUT, position);
        }
        let state = renderer_controls_from_ui(&renderer);
        renderer.set_recorder_state(state);
        (
            renderer.take_capture_sink_error(),
            renderer.take_playback_error(),
        )
    };
    if let Some(error) = capture_error {
        handle_capture_failure(&error);
        return;
    }
    if let Some(error) = playback_error {
        handle_playback_realtime_error(&error);
    }
}

fn take_playback_capture_error() -> Option<String> {
    let sessions = playback_sessions();
    let session = sessions.as_ref()?;
    let Ok(mut renderer) = renderer_lock(session) else {
        return None;
    };
    renderer.take_capture_sink_error()
}

fn take_playback_realtime_error() -> Option<String> {
    let sessions = playback_sessions();
    let session = sessions.as_ref()?;
    let Ok(mut renderer) = renderer_lock(session) else {
        return None;
    };
    renderer.take_playback_error()
}

fn handle_capture_failure(error: &str) {
    let _ = playback_stop();
    recorder::stop();
    let _ = take_playback_capture_error();
    let _ = take_playback_realtime_error();
    if error == "HD_IS_TOO_SLOW" {
        fluid_setup::lcd_show_drive_too_slow();
        set_output("status_message", "HD Is Too Slow");
    } else if error == DRIVE_FULL_ERROR {
        set_output("status_message", "HD24 drive is full");
    } else {
        set_output("status_message", &format!("Recording write error: {error}"));
    }
    update_snapshot();
}

fn handle_playback_realtime_error(error: &str) {
    let _ = playback_stop();
    recorder::stop();
    let _ = take_playback_capture_error();
    if error == "HD_IS_TOO_SLOW" {
        fluid_setup::lcd_show_drive_too_slow();
        set_output("status_message", "HD Is Too Slow");
    } else {
        set_output("status_message", &format!("Playback error: {error}"));
    }
    update_snapshot();
}

pub(crate) fn playback_update_mixer() {
    let sessions = playback_sessions();
    let Some(session) = sessions.as_ref() else {
        return;
    };
    let Ok(mut renderer) = renderer_lock(session) else {
        return;
    };
    renderer.set_mixer(mixer::state());
}

fn playback_renderer_state() -> Option<hd24_rust::RecorderState> {
    let sessions = playback_sessions();
    let session = sessions.as_ref()?;
    let renderer = renderer_lock(session).ok()?;
    Some(renderer.recorder())
}

fn playback_meter_peaks() -> Vec<f32> {
    let sessions = playback_sessions();
    let Some(session) = sessions.as_ref() else {
        return Vec::new();
    };
    let Ok(renderer) = renderer_lock(session) else {
        return Vec::new();
    };
    renderer.meter_peaks()
}

fn playback_master_peaks() -> [f32; 2] {
    let sessions = playback_sessions();
    let Some(session) = sessions.as_ref() else {
        return [0.0, 0.0];
    };
    let Ok(renderer) = renderer_lock(session) else {
        return [0.0, 0.0];
    };
    renderer.master_peaks()
}

fn playback_channel_peaks() -> Vec<f32> {
    let sessions = playback_sessions();
    let Some(session) = sessions.as_ref() else {
        return Vec::new();
    };
    let Ok(renderer) = renderer_lock(session) else {
        return Vec::new();
    };
    renderer.mixer_channel_peaks()
}

fn sync_playback_position() {
    if let Some(error) = take_playback_capture_error() {
        handle_capture_failure(&error);
        return;
    }
    if let Some(error) = take_playback_realtime_error() {
        handle_playback_realtime_error(&error);
        return;
    }
    let running = playback_is_running();
    let active = playback_is_active();
    let was_active = PLAYBACK_TIMER_WAS_ACTIVE.swap(active, Ordering::SeqCst);

    if !active {
        fluid_setup::tick_recorder_indicators();
        if running && should_sync_stopped_meters(playback_sessions().as_ref()) {
            fluid_setup::sync_recorder_meters(&playback_meter_peaks());
            update_snapshot();
            return;
        }
        let stale_session = playback_sessions().is_some() && !running;
        if !was_active && !stale_session {
            return;
        }
        idle_playback_cleanup();
        return;
    }

    let peaks = playback_meter_peaks();
    let master = playback_master_peaks();
    let channel_peaks = playback_channel_peaks();
    let Some(state) = playback_renderer_state() else {
        idle_playback_cleanup();
        return;
    };
    recorder::apply_state(state);
    let mut display_channel_peaks = channel_peaks;
    if display_channel_peaks.is_empty() && !peaks.is_empty() {
        // Fallback for older renderer states: show input track peaks on mixer strips.
        display_channel_peaks = peaks.to_vec();
    }
    fluid_setup::sync_recorder_meters(&peaks);
    fluid_setup::sync_copy_track_leds(&peaks);
    fluid_setup::sync_mixer_channel_meters(&display_channel_peaks);
    fluid_setup::sync_mixer_master_meters(master);
    update_snapshot();
}

fn idle_playback_cleanup() {
    if playback_sessions().is_some() {
        let _ = playback_stop();
    }
    recorder::stop();
    fluid_setup::sync_recorder_meters(&[]);
    fluid_setup::sync_copy_track_leds(&[]);
    fluid_setup::sync_mixer_channel_meters(&[]);
    fluid_setup::sync_mixer_master_meters([0.0, 0.0]);
    update_snapshot();
}

fn install_playback_timer() {
    app::add_timeout3(0.03, |handle| {
        sync_playback_position();
        app::repeat_timeout3(0.03, handle);
    });
}

fn main() {
    match run() {
        Ok(()) => {}
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

fn run() -> Result<(), String> {
    let options = parse_args(env::args().skip(1))?;
    if options.help {
        println!("{USAGE}");
        return Ok(());
    }
    if let Some(kind) = options.audio_backend {
        let _ = AUDIO_BACKEND_KIND.set(kind);
    }
    let _ = clear_clipboard_file();
    let (catalog, no_drive) = open_startup_catalog(&options)?;

    let application = app::App::default();
    install_playback_timer();
    let mut main_window = build_window(&catalog);
    main_window.show();
    if !no_drive {
        refresh_mount_speed(&catalog, &catalog_open_options(&catalog));
    }
    let (sender, receiver) = app::channel::<Command>();
    let _socket = match options.control_socket.as_ref() {
        Some(path) => Some(start_socket_server(
            path,
            move |command| sender.send(command),
            request_transfer_cancel,
            current_snapshot,
        )?),
        None => None,
    };
    install_sigint_handler();
    app::add_timeout3(0.1, poll_quit_request);
    if no_drive {
        dialog::alert_default(
            "No valid HD24 drive is connected to the system.\n\
             Use the File menu to resolve this problem.",
        );
    }
    while application.wait() {
        if QUIT_REQUESTED.swap(false, std::sync::atomic::Ordering::Relaxed) {
            request_quit();
        }
        if let Some(command) = receiver.recv() {
            apply_command(command);
        }
    }
    let _ = clear_clipboard_file();
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum InitialSelection {
    Device(PathBuf),
    SavedImage(PathBuf),
    None,
}

impl InitialSelection {
    fn path(&self) -> Option<&Path> {
        match self {
            Self::Device(path) | Self::SavedImage(path) => Some(path),
            Self::None => None,
        }
    }

    fn is_saved_image(&self) -> bool {
        matches!(self, Self::SavedImage(_))
    }
}

fn choose_initial_selection(
    options: &Options,
    detected: Option<PathBuf>,
    saved_image: Option<PathBuf>,
) -> InitialSelection {
    if let Some(path) = &options.device {
        return InitialSelection::Device(path.clone());
    }
    if let Some(path) = detected {
        return InitialSelection::Device(path);
    }
    match saved_image {
        Some(path) => InitialSelection::SavedImage(path),
        None => InitialSelection::None,
    }
}

fn initial_selection(options: &Options) -> InitialSelection {
    if let Some(path) = &options.device {
        return InitialSelection::Device(path.clone());
    }
    let detected = detect_fst_drives()
        .ok()
        .and_then(|drives| drives.into_iter().next());
    choose_initial_selection(options, detected, settings::last_image())
}

fn selected_open_mode() -> OpenMode {
    if settings::drive_write_enabled() {
        return OpenMode::ReadWrite;
    }
    OpenMode::ReadOnly
}

fn write_mode_error() -> Option<&'static str> {
    if let Some(catalog) = stored_catalog()
        && (catalog.header_path.is_some() || catalog.forced)
    {
        return Some(RECOVERY_WRITE_MESSAGE);
    }
    if settings::drive_write_enabled() {
        return None;
    }
    Some(READ_ONLY_WRITE_MESSAGE)
}

fn require_write_mode() -> bool {
    let Some(message) = write_mode_error() else {
        return true;
    };
    dialog::alert_default(message);
    false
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

fn mount_speed_label(catalog: &DriveCatalog) -> &'static str {
    if is_block_device_path(&catalog.path) {
        "Selecting Device"
    } else {
        "Selecting Image "
    }
}

fn refresh_mount_speed(catalog: &DriveCatalog, options: &CatalogOpenOptions) {
    let can_test =
        options.mode == OpenMode::ReadWrite && options.header_path.is_none() && !options.force;
    if !can_test {
        recorder::reset_mount_speed();
        return;
    }
    let label = mount_speed_label(catalog);
    fluid_setup::lcd_show_progress(label, 0);
    app::check();
    let result = run_mount_speed_probe(catalog, label);
    fluid_setup::lcd_restore_song_info();
    match result {
        Ok(result) => {
            let gated = hd24_rust::apply_speed_headroom(result.measured_bytes_per_second);
            recorder::set_mount_speed_details(gated, result.max_stall);
            if gated > 0 && !recorder::state().drive_speed_ok() {
                fluid_setup::lcd_show_drive_too_slow();
                let state = recorder::state();
                set_output(
                    "status_message",
                    &format!(
                        "HD is too slow: measured {} B/s, need {} B/s",
                        result.measured_bytes_per_second,
                        state.capture_bytes_per_second()
                    ),
                );
            }
        }
        Err(message) => {
            recorder::reset_mount_speed();
            set_output("status_message", &message);
        }
    }
}

/// Run the mount probe on a worker thread so the progress bar can follow
/// wall-clock time rather than the blocking write and flush cadence.
fn run_mount_speed_probe(
    catalog: &DriveCatalog,
    label: &str,
) -> Result<hd24_rust::MountSpeedResult, String> {
    let window = hd24_rust::SPEED_TEST_WINDOW;
    let catalog = catalog.clone();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("mount-speed-probe".to_owned())
        .spawn(move || {
            let mut no_progress = |_percent: u8| {};
            let result = hd24_rust::measure_catalog_write_speed_detailed(
                &catalog,
                hd24_rust::SpeedProbeOptions::default(),
                &mut no_progress,
            );
            let _ = sender.send(result);
        })
        .map_err(|error| format!("Mount speed test could not start: {error}"))?;
    let started = std::time::Instant::now();
    let mut reported_percent = 0u8;
    loop {
        match receiver.try_recv() {
            Ok(result) => {
                fluid_setup::lcd_show_progress(label, 100);
                return result.map_err(|error| format!("Mount speed test failed: {error}"));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                return Err("Mount speed test stopped unexpectedly".to_owned());
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        let percent = hd24_rust::mount_progress_percent(started.elapsed(), window);
        if percent != reported_percent {
            reported_percent = percent;
            fluid_setup::lcd_show_progress(label, percent.saturating_add(1));
        }
        app::check();
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

fn persist_project_selection() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        return;
    }
    if write_mode_error().is_some() {
        return;
    }
    let Some(index) = choice_value_opt("project_name") else {
        return;
    };
    if index >= catalog.projects.len() {
        return;
    }
    let _ = set_last_project(&catalog.path, index + 1);
}

fn persist_song_selection() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        return;
    }
    if write_mode_error().is_some() {
        return;
    }
    let Some(project_index) = choice_value_opt("project_name") else {
        return;
    };
    let Some(project) = catalog.projects.get(project_index) else {
        return;
    };
    let Some(song_index) = choice_value_opt("song_name") else {
        return;
    };
    if song_index == 0 || song_index > project.songs.len() {
        return;
    }
    let _ = set_last_song(&catalog.path, project_index + 1, song_index);
}

fn project_choice_changed_ui() {
    if commit_pending_undo_changes_on_selection() {
        if let Some(catalog) = stored_catalog() {
            populate_project_choice(&catalog);
        }
        refresh_song_choice();
        return;
    }
    refresh_song_choice();
}

fn song_choice_changed_ui() {
    if commit_pending_undo_changes_on_selection() {
        refresh_song_choice();
        return;
    }
    refresh_song_info();
}

fn open_initial_catalog_with_options(
    selection: &InitialSelection,
    options: &Options,
) -> Result<Option<DriveCatalog>, String> {
    let Some(path) = selection.path() else {
        return Ok(None);
    };
    let catalog_options = CatalogOpenOptions {
        mode: selected_open_mode(),
        header_path: options.header.clone(),
        force: options.force,
    };
    match DriveCatalog::open_with_options(path, catalog_options.clone()) {
        Ok(catalog) => {
            settings::remember_image(&catalog.path);
            Ok(Some(catalog))
        }
        Err(_) if selection.is_saved_image() && !options.force && options.header.is_none() => {
            Ok(None)
        }
        Err(error) => Err(format!("Cannot open {}: {error}", path.display())),
    }
}

fn catalog_open_options(catalog: &DriveCatalog) -> CatalogOpenOptions {
    DriveSource::from_catalog(catalog).open_options()
}

fn reload_drive_sources() {
    let mut set = drive_set();
    set.sources = [
        settings::drive_source(0).map(DriveSource::from_path),
        settings::drive_source(1).map(DriveSource::from_path),
    ];
    set.active = None;
}

fn open_startup_catalog(options: &Options) -> Result<(DriveCatalog, bool), String> {
    reload_drive_sources();
    let last_active = settings::last_active_drive();
    if let Some(path) = &options.device {
        return open_startup_device(path, options, last_active);
    }
    match last_active {
        settings::LastActiveDrive::None => Ok((DriveCatalog::empty(), true)),
        settings::LastActiveDrive::Drive(preferred) => match open_persisted_catalog(preferred) {
            Some(catalog) => Ok((catalog, false)),
            None => Ok((DriveCatalog::empty(), true)),
        },
        settings::LastActiveDrive::Unset => open_first_run_catalog(options),
    }
}

fn open_startup_device(
    path: &Path,
    options: &Options,
    last_active: settings::LastActiveDrive,
) -> Result<(DriveCatalog, bool), String> {
    let index = match last_active {
        settings::LastActiveDrive::Drive(index) => index,
        _ => 0,
    };
    let catalog_options = CatalogOpenOptions {
        mode: selected_open_mode(),
        header_path: options.header.clone(),
        force: options.force,
    };
    match DriveCatalog::open_with_options(path, catalog_options) {
        Ok(catalog) => {
            persist_mounted_source(index, &catalog);
            Ok((catalog, false))
        }
        Err(error) => Err(format!("Cannot open {}: {error}", path.display())),
    }
}

fn open_persisted_catalog(preferred: usize) -> Option<DriveCatalog> {
    for offset in 0..DRIVE_COUNT {
        let index = (preferred + offset) % DRIVE_COUNT;
        let Some(source) = drive_source(index) else {
            continue;
        };
        let Ok(catalog) = DriveCatalog::open_with_options(&source.path, source.open_options())
        else {
            continue;
        };
        persist_mounted_source(index, &catalog);
        return Some(catalog);
    }
    None
}

fn open_first_run_catalog(options: &Options) -> Result<(DriveCatalog, bool), String> {
    let selection = initial_selection(options);
    let Some(catalog) = open_initial_catalog_with_options(&selection, options)? else {
        return Ok((DriveCatalog::empty(), true));
    };
    let index = drive_slot_for_path(&catalog.path).unwrap_or(0);
    persist_mounted_source(index, &catalog);
    Ok((catalog, false))
}

fn drive_slot_for_path(path: &Path) -> Option<usize> {
    (0..DRIVE_COUNT).find(|index| drive_source(*index).is_some_and(|source| source.path == path))
}

fn build_window(catalog: &DriveCatalog) -> window::Window {
    let mut fluid_layout = fluid_ui::HD24Layout::make_window();
    fluid_setup::setup(&mut fluid_layout);
    group::Group::set_current(None::<&group::Group>);

    let mut main_window = window::Window::default().with_size(605, 530);
    main_window.set_label("HD24connect");
    main_window.set_id("main_window");
    main_window.set_color(enums::Color::Light2);
    main_window.begin();

    let mut menu_bar = menu::MenuBar::default().with_pos(0, 0).with_size(640, 24);
    menu_bar.set_id("main_menu_bar");
    menu_bar.set_color(enums::Color::Light2);
    add_menu_item(
        &mut menu_bar,
        "&File/&Detect HD24 drives",
        menu::MenuFlag::MenuDivider,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Open drive image...",
        menu::MenuFlag::Normal,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Save drive image...",
        menu::MenuFlag::Normal,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/Save &changes",
        menu::MenuFlag::Inactive,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Revert changes",
        menu::MenuFlag::MenuDivider | menu::MenuFlag::Inactive,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Catalog/&Export catalog...",
        menu::MenuFlag::Normal,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Catalog/&Print catalog",
        menu::MenuFlag::MenuDivider,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Mixer/&Save mixer settings to file,,,",
        menu::MenuFlag::Normal,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Mixer/&Load mixer settings from file...",
        menu::MenuFlag::MenuDivider,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Mixer/&Save mixer settings to HD24 drive,,,",
        menu::MenuFlag::Inactive,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Mixer/&Load mixer settings from HD24 drive...",
        menu::MenuFlag::Inactive,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Recovery",
        menu::MenuFlag::Submenu | menu::MenuFlag::MenuDivider,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Recovery/&Select device...",
        menu::MenuFlag::Normal,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Recovery/Load &header file...",
        menu::MenuFlag::Normal,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Recovery/&Create header file...",
        menu::MenuFlag::Normal,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Recovery/Recover song from &power failure",
        menu::MenuFlag::Normal,
    );
    add_menu_item(
        &mut menu_bar,
        "&File/&Recovery/&Wavefix...",
        menu::MenuFlag::Normal,
    );
    add_menu_item(&mut menu_bar, "&File/E&xit", menu::MenuFlag::Normal);
    add_menu_item_with_shortcut(
        &mut menu_bar,
        "&Edit/Set Edit &Start",
        enums::Shortcut::Ctrl | '[',
        menu::MenuFlag::Normal,
    );
    add_menu_item_with_shortcut(
        &mut menu_bar,
        "&Edit/Set Edit &End",
        enums::Shortcut::Ctrl | ']',
        menu::MenuFlag::Normal | menu::MenuFlag::MenuDivider,
    );
    add_menu_item_with_shortcut(
        &mut menu_bar,
        "&Edit/&Copy",
        enums::Shortcut::Ctrl | 'c',
        menu::MenuFlag::Normal,
    );
    add_menu_item_with_shortcut(
        &mut menu_bar,
        "&Edit/&Copy Mix",
        enums::Shortcut::Ctrl | enums::Shortcut::Shift | 'c',
        menu::MenuFlag::Normal,
    );
    add_menu_item_with_shortcut(
        &mut menu_bar,
        "&Edit/&Replace",
        enums::Shortcut::Ctrl | 'v',
        menu::MenuFlag::Normal | menu::MenuFlag::MenuDivider,
    );
    add_menu_item_with_shortcut(
        &mut menu_bar,
        "&Edit/&Undo",
        enums::Shortcut::Ctrl | 'z',
        menu::MenuFlag::Inactive,
    );
    add_menu_item_with_shortcut(
        &mut menu_bar,
        "&Edit/&Redo",
        enums::Shortcut::Ctrl | enums::Shortcut::Shift | 'z',
        menu::MenuFlag::Inactive,
    );
    add_menu_item(
        &mut menu_bar,
        "&Tools/Alter &order of songs in project",
        menu::MenuFlag::Submenu | menu::MenuFlag::MenuDivider,
    );
    add_menu_item(
        &mut menu_bar,
        "&Tools/Alter &order of songs in project/Sort &Alphabetically",
        menu::MenuFlag::Normal,
    );
    add_menu_item(&mut menu_bar, "&Tools/&Options...", menu::MenuFlag::Normal);
    add_menu_item(
        &mut menu_bar,
        "&Tools/Format...",
        menu::MenuFlag::MenuDivider,
    );
    add_menu_item(&mut menu_bar, "&Effects/&Generate", menu::MenuFlag::Submenu);
    add_menu_item(
        &mut menu_bar,
        "&Effects/&Generate/SMPTE",
        menu::MenuFlag::Normal,
    );
    add_menu_item(
        &mut menu_bar,
        "&Effects/&Generate/Silence",
        menu::MenuFlag::Normal,
    );
    add_menu_item(
        &mut menu_bar,
        "&Effects/&Generate/Click track...",
        menu::MenuFlag::Normal,
    );
    add_menu_item(
        &mut menu_bar,
        "&Effects/&Reverse audio",
        menu::MenuFlag::Normal,
    );
    add_menu_item(&mut menu_bar, "&Effects/&Fade in", menu::MenuFlag::Normal);
    add_menu_item(&mut menu_bar, "&Effects/Fade &out", menu::MenuFlag::Normal);
    add_menu_item(&mut menu_bar, "&Help/&About", menu::MenuFlag::Normal);
    add_menu_item(&mut menu_bar, "&Help/System &Info", menu::MenuFlag::Normal);
    add_menu_item(
        &mut menu_bar,
        "&Help/Report a &bug or request a feature",
        menu::MenuFlag::Normal,
    );
    add_menu_item(&mut menu_bar, "&Help/&Credits", menu::MenuFlag::Normal);

    let mut tabs = group::Tabs::default().with_pos(0, 25).with_size(610, 485);
    tabs.set_id("main_tabs");
    tabs.begin();
    fluid_setup::attach_drive(&mut fluid_layout, &mut tabs);
    fluid_setup::attach_recorder(&mut fluid_layout, &mut tabs);
    fluid_setup::attach_mixer(&mut fluid_layout, &mut tabs);
    fluid_setup::attach_copy(&mut fluid_layout, &mut tabs);
    fluid_setup::attach_to_hd24(&mut fluid_layout, &mut tabs);
    fluid_setup::attach_hd24_to_hd24(&mut fluid_layout, &mut tabs);
    let _ = tabs.set_value(&fluid_layout.tabDrive);
    tabs.end();
    tabs.set_callback(|_| update_snapshot());

    add_status_bar();
    main_window.end();
    main_window.set_callback(move |_| {
        request_quit();
    });
    main_window.handle({
        let menu_bar_handle = menu_bar.clone();
        move |_, event| {
            if event != enums::Event::Shortcut && event != enums::Event::KeyDown {
                return false;
            }
            let shortcut = app::event_state();
            let key = app::event_key();
            let normalized = shortcut | enums::Shortcut::from_key(key);
            let Some(action) = menu_shortcut_action(normalized) else {
                return false;
            };
            let Some(path) = menu_path_for_action(action) else {
                return false;
            };
            if let Some(item) = menu_bar_handle.find_item(path)
                && !item.active()
            {
                return true;
            }
            apply_menu_action(action);
            true
        }
    });
    icon::apply(&mut main_window);
    refresh_edit_menu();
    update_widgets(catalog);
    main_window
}

#[allow(dead_code)]
fn build_drive_tab() {
    let mut drive_tab = group::Group::default()
        .with_pos(0, 45)
        .with_size(605, 465)
        .with_label("Drive");
    drive_tab.set_frame(enums::FrameType::UpBox);
    drive_tab.set_color(enums::Color::Light2);
    drive_tab.set_label_font(enums::Font::HelveticaBold);
    drive_tab.set_label_size(12);
    drive_tab.set_align(enums::Align::TopLeft);
    drive_tab.begin();

    let mut drive_name = menu::Choice::default()
        .with_pos(155, 80)
        .with_size(425, 20)
        .with_label("Drive name:");
    drive_name.set_id("drive_name");
    drive_name.set_down_frame(enums::FrameType::BorderBox);
    drive_name.set_label_size(12);
    drive_name.set_text_size(12);

    let mut fs_version = output::Output::default()
        .with_pos(305, 105)
        .with_size(50, 20)
        .with_label("FS version:");
    fs_version.set_id("drive_version");
    fs_version.set_label_size(12);
    fs_version.set_text_size(12);
    fs_version.clear_visible_focus();

    let mut projects = output::Output::default()
        .with_pos(155, 105)
        .with_size(70, 20)
        .with_label("Number of projects:");
    projects.set_id("drive_projects");
    projects.set_label_size(12);
    projects.set_text_size(12);
    projects.clear_visible_focus();

    let mut rename = button::Button::default()
        .with_pos(510, 105)
        .with_size(85, 20)
        .with_label("Rename...");
    rename.set_id("drive_rename");
    rename.set_label_size(12);
    rename.deactivate();
    rename.set_tooltip("Rename the volume label on a writable drive image.");
    rename.set_callback(|_| rename_drive());

    let mut free_space = output::Output::default()
        .with_pos(155, 130)
        .with_size(140, 20)
        .with_label("Free space preview:");
    free_space.set_id("drive_free_space");
    free_space.set_label_size(12);
    free_space.set_text_size(12);
    free_space.clear_visible_focus();

    let mut rate = menu::Choice::default()
        .with_pos(320, 130)
        .with_size(85, 20)
        .with_label("at ");
    rate.set_id("drive_rate");
    rate.set_down_frame(enums::FrameType::BorderBox);
    rate.set_label_size(12);
    rate.set_text_size(12);
    for choice in RATE_CHOICES {
        rate.add_choice(&choice.to_string());
    }
    rate.set_value(1);
    rate.set_callback(|_| refresh_free_space());

    let mut tracks = menu::Choice::default()
        .with_pos(435, 130)
        .with_size(75, 20)
        .with_label("Hz, ");
    tracks.set_id("drive_tracks");
    tracks.set_down_frame(enums::FrameType::BorderBox);
    tracks.set_label_size(12);
    tracks.set_text_size(12);
    for choice in TRACK_CHOICES {
        tracks.add_choice(&choice.to_string());
    }
    tracks.set_value(5);
    tracks.set_callback(|_| refresh_free_space());

    let mut _tracks_label = fltk::frame::Frame::default()
        .with_pos(510, 130)
        .with_size(55, 20)
        .with_label("tracks");
    _tracks_label.set_label_size(12);
    _tracks_label.set_align(enums::Align::Left | enums::Align::Inside);

    let mut _drive_info = fltk::frame::Frame::default()
        .with_pos(0, 58)
        .with_size(5, 17)
        .with_label("Drive information");
    _drive_info.set_label_font(enums::Font::HelveticaBold);
    _drive_info.set_label_size(12);
    _drive_info.set_align(enums::Align::Right);

    let mut catalog = text::TextDisplay::default()
        .with_pos(5, 190)
        .with_size(595, 310)
        .with_label("Drive contents");
    catalog.set_id("drive_catalog");
    catalog.set_frame(enums::FrameType::DownBox);
    catalog.set_label_font(enums::Font::HelveticaBold);
    catalog.set_label_size(12);
    catalog.set_align(enums::Align::TopLeft);
    catalog.set_text_font(enums::Font::Courier);
    catalog.set_text_size(12);
    catalog.set_scrollbar_align(enums::Align::Right);
    catalog.set_buffer(Some(text::TextBuffer::default()));

    let mut delete_image = button::Button::default()
        .with_pos(455, 105)
        .with_size(55, 20)
        .with_label("Delete");
    delete_image.set_id("drive_delete_image");
    delete_image.set_label_size(12);
    delete_image.deactivate();
    delete_image.set_tooltip("Requires write support (not ported yet).");

    let mut new_image = button::Button::default()
        .with_pos(360, 105)
        .with_size(95, 20)
        .with_label("New Image...");
    new_image.set_id("drive_new_image");
    new_image.set_label_size(12);
    new_image.deactivate();
    new_image.set_tooltip("Create and open a new smart drive image.");
    new_image.set_callback(|_| create_new_image_ui());

    let mut _write_protected_note = fltk::frame::Frame::default()
        .with_pos(235, 175)
        .with_size(365, 15)
        .with_label("Songs marked * are write-protected.");
    _write_protected_note.set_label_font(enums::Font::HelveticaBold);
    _write_protected_note.set_label_size(12);
    _write_protected_note.set_align(enums::Align::Right | enums::Align::Inside);

    let mut drive_help = button::Button::default()
        .with_pos(580, 80)
        .with_size(20, 20)
        .with_label("?");
    drive_help.set_frame(enums::FrameType::FlatBox);
    drive_help.set_down_frame(enums::FrameType::FlatBox);
    drive_help.set_color(enums::Color::Selection);
    drive_help.set_selection_color(enums::Color::Selection);
    drive_help.set_label_font(enums::Font::HelveticaBold);
    drive_help.set_label_size(11);
    drive_help.set_label_color(enums::Color::Background2);
    drive_help.set_tooltip("Click here for more information about the drive.");
    drive_help.set_callback(|_| {
        dialog::alert_default(
            "The Drive tab shows the drive name, file-system version, project count,\n\
             free-space estimate and complete song catalog.",
        );
    });

    let mut _safety_label = fltk::frame::Frame::default()
        .with_pos(35, 155)
        .with_size(120, 20)
        .with_label("Drive safety:");
    _safety_label.set_label_size(12);
    _safety_label.set_align(enums::Align::Right | enums::Align::Inside);

    let access_mode = group::Group::default().with_pos(55, 150).with_size(510, 25);
    access_mode.begin();

    let mut readonly = button::RadioRoundButton::default()
        .with_pos(155, 155)
        .with_size(100, 20)
        .with_label("Read only");
    readonly.set_down_frame(enums::FrameType::RoundDownBox);
    readonly.set_label_size(12);
    readonly.toggle(true);

    let mut readwrite = button::RadioRoundButton::default()
        .with_pos(255, 155)
        .with_size(100, 20)
        .with_label("Read/write");
    readwrite.set_down_frame(enums::FrameType::RoundDownBox);
    readwrite.set_label_size(12);
    readwrite.deactivate();
    readwrite.set_tooltip("Allow metadata writes to the selected image or physical drive.");

    let mut safety_help = button::Button::default()
        .with_pos(355, 155)
        .with_size(20, 20)
        .with_label("?");
    safety_help.set_frame(enums::FrameType::FlatBox);
    safety_help.set_color(enums::Color::Selection);
    safety_help.set_label_font(enums::Font::HelveticaBold);
    safety_help.set_label_size(11);
    safety_help.set_label_color(enums::Color::Background2);
    safety_help.set_tooltip("Click here for more information about drive safety.");
    safety_help.set_callback(|_| {
        dialog::alert_default(
            "Read only opens the selected image or drive without write access.\n\
             Read/write permits metadata and song-length writes; a failed\n\
             physical-drive write open falls back to read-only.",
        );
    });

    access_mode.end();
    drive_tab.end();
}

#[allow(dead_code)]
fn build_project_song_tab() {
    let mut tab = group::Group::default()
        .with_pos(0, 45)
        .with_size(605, 465)
        .with_label("Project/Song");
    tab.set_frame(enums::FrameType::UpBox);
    tab.set_color(enums::Color::Light2);
    tab.set_label_font(enums::Font::HelveticaBold);
    tab.set_label_size(12);
    tab.set_align(enums::Align::TopLeft);
    tab.begin();

    let mut project_name = menu::Choice::default()
        .with_pos(155, 80)
        .with_size(440, 20)
        .with_label("Project name:");
    project_name.set_id("project_name");
    project_name.set_down_frame(enums::FrameType::BorderBox);
    project_name.set_label_size(12);
    project_name.set_text_size(12);
    project_name.set_callback(|_| project_choice_changed_ui());

    let mut project_songs = output::Output::default()
        .with_pos(155, 105)
        .with_size(85, 20)
        .with_label("Number of songs:");
    project_songs.set_id("project_songs");
    project_songs.set_label_size(12);
    project_songs.set_text_size(12);
    project_songs.clear_visible_focus();

    let mut song_name = menu::Choice::default()
        .with_pos(155, 155)
        .with_size(440, 20)
        .with_label("Song name:");
    song_name.set_id("song_name");
    song_name.set_down_frame(enums::FrameType::BorderBox);
    song_name.set_label_size(12);
    song_name.set_text_size(12);
    song_name.set_callback(|_| song_choice_changed_ui());

    let mut song_tracks = output::Output::default()
        .with_pos(155, 180)
        .with_size(90, 20)
        .with_label("Number of tracks:");
    song_tracks.set_id("song_tracks");
    song_tracks.set_label_size(12);
    song_tracks.set_text_size(12);
    song_tracks.clear_visible_focus();

    let mut song_duration = output::Output::default()
        .with_pos(155, 205)
        .with_size(90, 20)
        .with_label("Duration:");
    song_duration.set_id("song_duration");
    song_duration.set_label_size(12);
    song_duration.set_text_size(12);
    song_duration.clear_visible_focus();

    let mut song_sample_rate = output::Output::default()
        .with_pos(155, 230)
        .with_size(90, 20)
        .with_label("Sample rate:");
    song_sample_rate.set_id("song_sample_rate");
    song_sample_rate.set_label_size(12);
    song_sample_rate.set_text_size(12);
    song_sample_rate.clear_visible_focus();

    let mut song_bit_depth = output::Output::default()
        .with_pos(155, 255)
        .with_size(90, 20)
        .with_label("Bit depth:");
    song_bit_depth.set_id("song_bit_depth");
    song_bit_depth.set_label_size(12);
    song_bit_depth.set_text_size(12);
    song_bit_depth.clear_visible_focus();

    let mut locate_points = menu::Choice::default()
        .with_pos(155, 280)
        .with_size(215, 20)
        .with_label("Locate points:");
    locate_points.set_id("song_locate_points");
    locate_points.set_down_frame(enums::FrameType::BorderBox);
    locate_points.set_label_size(12);
    locate_points.set_text_size(12);
    locate_points.deactivate();

    disabled_button(
        155,
        300,
        175,
        20,
        "Go",
        "song_go_locate",
        "Transport support is not ported yet.",
    );

    let mut track_slip = menu::Choice::default()
        .with_pos(155, 320)
        .with_size(215, 20)
        .with_label("Track slip:");
    track_slip.set_id("song_track_slip");
    track_slip.set_down_frame(enums::FrameType::BorderBox);
    track_slip.set_label_size(12);
    track_slip.set_text_size(12);
    track_slip.set_callback(|_| update_track_slip_controls());
    track_slip.deactivate();

    let mut edit_track_slip = button::Button::default()
        .with_pos(370, 320)
        .with_size(85, 20)
        .with_label("Edit...");
    edit_track_slip.set_id("song_edit_track_slip");
    edit_track_slip.set_label_size(12);
    edit_track_slip.set_callback(|_| edit_track_slip_ui());
    edit_track_slip.deactivate();

    let mut write_protected = button::CheckButton::default()
        .with_pos(155, 350)
        .with_size(20, 25)
        .with_label("Song is write protected");
    write_protected.set_id("song_write_protected");
    write_protected.set_down_frame(enums::FrameType::DownBox);
    write_protected.set_label_size(12);
    write_protected.set_align(enums::Align::Right);
    write_protected.set_callback(|_| update_song_write_protection());
    write_protected.deactivate();

    let mut song_messages = output::Output::default()
        .with_pos(155, 380)
        .with_size(440, 40)
        .with_label("Recovery messages:");
    song_messages.set_id("song_messages");
    song_messages.set_label_size(12);
    song_messages.set_text_size(12);
    song_messages.clear_visible_focus();

    let mut project_rename = button::Button::default()
        .with_pos(510, 105)
        .with_size(85, 20)
        .with_label("Rename...");
    project_rename.set_id("project_rename");
    project_rename.set_label_size(12);
    project_rename.deactivate();
    project_rename.set_tooltip("Rename the selected project.");
    project_rename.set_callback(|_| rename_project());

    let mut project_delete = button::Button::default()
        .with_pos(455, 105)
        .with_size(55, 20)
        .with_label("Delete");
    project_delete.set_id("project_delete");
    project_delete.set_label_size(12);
    project_delete.deactivate();
    project_delete.set_tooltip("Delete the selected empty project.");
    project_delete.set_callback(|_| delete_project_ui());

    let mut project_create = button::Button::default()
        .with_pos(360, 105)
        .with_size(95, 20)
        .with_label("New Project...");
    project_create.set_id("project_create");
    project_create.set_label_size(12);
    project_create.deactivate();
    project_create.set_tooltip("Create a new empty project.");
    project_create.set_callback(|_| create_project_ui());

    let mut song_rename = button::Button::default()
        .with_pos(510, 180)
        .with_size(85, 20)
        .with_label("Rename...");
    song_rename.set_id("song_rename");
    song_rename.set_label_size(12);
    song_rename.deactivate();
    song_rename.set_tooltip("Rename the selected song.");
    song_rename.set_callback(|_| rename_song());

    let mut song_delete = button::Button::default()
        .with_pos(455, 180)
        .with_size(55, 20)
        .with_label("Delete");
    song_delete.set_id("song_delete");
    song_delete.set_label_size(12);
    song_delete.deactivate();
    song_delete.set_tooltip("Delete the selected empty song.");
    song_delete.set_callback(|_| delete_song_ui());

    let mut song_create = button::Button::default()
        .with_pos(360, 180)
        .with_size(95, 20)
        .with_label("New Song...");
    song_create.set_id("song_create");
    song_create.set_label_size(12);
    song_create.deactivate();
    song_create.set_tooltip("Create a new empty song.");
    song_create.set_callback(|_| create_song_ui());

    disabled_button(
        370,
        280,
        85,
        20,
        "Edit...",
        "song_edit_locate",
        "Requires write support (not ported yet).",
    );

    disabled_button(
        460,
        280,
        60,
        20,
        "Save...",
        "song_save_locate",
        "Locate-point file support is not ported yet.",
    );

    disabled_button(
        520,
        280,
        60,
        20,
        "Load...",
        "song_load_locate",
        "Locate-point file support is not ported yet.",
    );

    let mut _project_info = fltk::frame::Frame::default()
        .with_pos(0, 58)
        .with_size(5, 17)
        .with_label("Project information");
    _project_info.set_label_font(enums::Font::HelveticaBold);
    _project_info.set_label_size(12);
    _project_info.set_align(enums::Align::Right);

    let mut _song_info = fltk::frame::Frame::default()
        .with_pos(0, 138)
        .with_size(5, 17)
        .with_label("Song information");
    _song_info.set_label_font(enums::Font::HelveticaBold);
    _song_info.set_label_size(12);
    _song_info.set_align(enums::Align::Right);

    let mut _hz = fltk::frame::Frame::default()
        .with_pos(245, 230)
        .with_size(19, 20)
        .with_label("Hz");
    _hz.set_label_size(12);
    _hz.set_align(enums::Align::Left | enums::Align::Inside);

    let mut _duration_hint = fltk::frame::Frame::default()
        .with_pos(245, 205)
        .with_size(195, 20)
        .with_label("hours:minutes:seconds.frames");
    _duration_hint.set_label_size(12);
    _duration_hint.set_align(enums::Align::Left | enums::Align::Inside);

    let mut song_help = button::Button::default()
        .with_pos(580, 280)
        .with_size(20, 20)
        .with_label("?");
    song_help.set_frame(enums::FrameType::FlatBox);
    song_help.set_down_frame(enums::FrameType::FlatBox);
    song_help.set_color(enums::Color::Selection);
    song_help.set_selection_color(enums::Color::Selection);
    song_help.set_label_font(enums::Font::HelveticaBold);
    song_help.set_label_size(11);
    song_help.set_label_color(enums::Color::Background2);
    song_help.set_tooltip("Click here for more information about the song.");
    song_help.set_callback(|_| {
        dialog::alert_default(
            "The Project/Song tab shows project and song metadata read from the drive.\n\
             Editing songs and locate points requires write support.",
        );
    });

    tab.end();
}

#[allow(dead_code)]
fn build_copy_to_pc_tab() {
    let mut tab = group::Group::default()
        .with_pos(0, 45)
        .with_size(605, 465)
        .with_label("Copy to PC");
    tab.set_frame(enums::FrameType::UpBox);
    tab.set_color(enums::Color::Light2);
    tab.set_label_font(enums::Font::HelveticaBold);
    tab.set_label_size(12);
    tab.set_align(enums::Align::TopLeft);
    tab.begin();

    let mut source = output::Output::default()
        .with_pos(130, 55)
        .with_size(450, 20)
        .with_label("Transfer source:");
    source.set_id("copy_source");
    source.set_label_size(12);
    source.set_text_size(12);
    source.clear_visible_focus();

    let mut track_label = fltk::frame::Frame::default()
        .with_pos(10, 92)
        .with_size(70, 20)
        .with_label("Tracks:");
    track_label.set_label_size(12);
    track_label.set_align(enums::Align::Right | enums::Align::Inside);

    for index in 0..MAX_TRACKS {
        let gap = if index >= 16 { 12 } else { 0 };
        let mut led = fltk::frame::Frame::default()
            .with_pos(85 + index as i32 * 20 + gap, 80)
            .with_size(20, 14)
            .with_label(&format!("{:02}", index + 1));
        led.set_frame(enums::FrameType::FlatBox);
        led.set_color(enums::Color::Light2);
        led.set_label_size(12);
        led.set_align(enums::Align::Center | enums::Align::Inside);
    }

    let mut invert = button::Button::default()
        .with_pos(10, 112)
        .with_size(65, 20)
        .with_label("Invert");
    invert.set_id("copy_invert_tracks");
    invert.set_label_size(12);
    invert.set_tooltip("Invert the current track selection.");
    invert.set_callback(|_| set_copy_tracks(&TrackSelection::Invert));

    for index in 0..MAX_TRACKS {
        let gap = if index >= 16 { 12 } else { 0 };
        let x = 85 + index as i32 * 20 + gap;
        let mut checkbox = button::CheckButton::default()
            .with_pos(x, 92)
            .with_size(20, 20);
        let id = format!("copy_track_{:02}", index + 1);
        checkbox.set_id(&id);
        checkbox.set_checked(true);
        checkbox.set_tooltip(&format!("Copy logical track {}.", index + 1));
    }

    let mut mix_left = button::CheckButton::default()
        .with_pos(85, 115)
        .with_size(20, 20)
        .with_label("Mixer Left");
    mix_left.set_id("copy_mix_left");
    mix_left.set_label_size(12);
    mix_left.set_align(enums::Align::Left);
    mix_left.set_tooltip("Export the mixer stereo master instead of separate tracks.");
    mix_left.set_callback(|_| refresh_copy_mix_state());

    let mut mix_right = button::CheckButton::default()
        .with_pos(105, 115)
        .with_size(20, 20)
        .with_label("Right");
    mix_right.set_id("copy_mix_right");
    mix_right.set_label_size(12);
    mix_right.set_align(enums::Align::Right);
    mix_right.set_tooltip("Export the mixer stereo master instead of separate tracks.");
    mix_right.set_callback(|_| refresh_copy_mix_state());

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

    let mut range_button = button::Button::default()
        .with_pos(505, 115)
        .with_size(80, 20)
        .with_label("Range...");
    range_button.set_id("copy_range_dialog");
    range_button.set_label_size(12);
    range_button.set_tooltip("Open the FLUID-generated range dialog.");
    range_button.set_callback(|_| open_range_dialog());

    let mut target_label = fltk::frame::Frame::default()
        .with_pos(10, 153)
        .with_size(305, 17)
        .with_label("Transfer target:");
    target_label.set_label_font(enums::Font::HelveticaBold);
    target_label.set_label_size(12);

    let mut directory = input::Input::default()
        .with_pos(85, 175)
        .with_size(415, 20)
        .with_label("Project dir:");
    directory.set_id("copy_project_dir");
    directory.set_label_size(12);
    directory.set_text_size(12);
    directory.set_value(".");

    let mut browse = button::Button::default()
        .with_pos(505, 175)
        .with_size(85, 20)
        .with_label("Browse...");
    browse.set_id("copy_browse");
    browse.set_label_size(12);
    browse.set_tooltip("Choose the directory that receives the WAV files.");
    browse.set_callback(|_| choose_copy_directory());

    let mut format = menu::Choice::default()
        .with_pos(85, 200)
        .with_size(160, 20)
        .with_label("File format:");
    format.set_id("copy_format");
    format.set_down_frame(enums::FrameType::BorderBox);
    format.set_label_size(12);
    format.set_text_size(12);
    for choice in CopyFormat::ALL {
        format.add_choice(choice.description());
    }
    format.set_value(1);

    let mut custom_rate = button::CheckButton::default()
        .with_pos(10, 345)
        .with_size(20, 20)
        .with_label("Stamp files with a custom sample rate");
    custom_rate.set_id("copy_custom_rate");
    custom_rate.set_label_size(12);
    custom_rate.set_align(enums::Align::Right);
    custom_rate.set_callback(|_| refresh_copy_rate_state());

    let mut rate_choice = menu::Choice::default()
        .with_pos(105, 370)
        .with_size(295, 20)
        .with_label("Sample rate:");
    rate_choice.set_id("copy_ratechoice");
    rate_choice.set_down_frame(enums::FrameType::BorderBox);
    rate_choice.set_label_size(12);
    rate_choice.set_text_size(12);
    for rate in RATE_CHOICES {
        rate_choice.add_choice(&rate.to_string());
    }
    rate_choice.add_choice("user");
    rate_choice.set_value(1);
    rate_choice.set_callback(|_| {
        let value = choice_value("copy_ratechoice") as usize;
        if let Some(rate) = RATE_CHOICES.get(value) {
            set_input("copy_sample_rate", &rate.to_string());
        }
    });

    let mut stamp_rate = input::Input::default()
        .with_pos(425, 370)
        .with_size(120, 20)
        .with_label("Hz");
    stamp_rate.set_id("copy_sample_rate");
    stamp_rate.set_label_size(12);
    stamp_rate.set_text_size(12);
    stamp_rate.set_value("48000");
    stamp_rate.deactivate();

    let mut rate_help = button::Button::default()
        .with_pos(400, 370)
        .with_size(20, 20)
        .with_label("?");
    rate_help.set_frame(enums::FrameType::FlatBox);
    rate_help.set_down_frame(enums::FrameType::FlatBox);
    rate_help.set_color(enums::Color::Selection);
    rate_help.set_selection_color(enums::Color::Selection);
    rate_help.set_label_font(enums::Font::HelveticaBold);
    rate_help.set_label_size(11);
    rate_help.set_label_color(enums::Color::Background2);
    rate_help.set_tooltip("Click here for an explanation about sample rate stamping.");
    rate_help.set_callback(|_| {
        dialog::alert_default(
            "A custom rate changes only the WAV header; audio is not resampled. Mixdown files \
             use the source song's rate.",
        );
    });

    let mut options_label = fltk::frame::Frame::default()
        .with_pos(10, 243)
        .with_size(305, 17)
        .with_label("Transfer options:");
    options_label.set_frame(enums::FrameType::FlatBox);
    options_label.set_color(enums::Color::Light2);
    options_label.set_label_font(enums::Font::HelveticaBold);
    options_label.set_label_size(12);
    options_label.set_align(enums::Align::Left | enums::Align::Inside);

    let mut autosplit = button::CheckButton::default()
        .with_pos(10, 265)
        .with_size(20, 20)
        .with_label("Automatically limit size of exported files");
    autosplit.set_id("copy_autosplit");
    autosplit.set_frame(enums::FrameType::FlatBox);
    autosplit.set_color(enums::Color::Light2);
    autosplit.set_label_size(12);
    autosplit.set_align(enums::Align::Right);
    autosplit.set_checked(true);
    autosplit.set_callback(|_| refresh_copy_split_state());

    let mut split_choice = menu::Choice::default()
        .with_pos(105, 290)
        .with_size(295, 20)
        .with_label("Split every:");
    split_choice.set_id("copy_split_choice");
    split_choice.set_down_frame(enums::FrameType::BorderBox);
    split_choice.set_label_size(12);
    split_choice.set_text_size(12);
    for label in SPLIT_LABELS {
        split_choice.add_choice(label);
    }
    split_choice.set_value(2);
    split_choice.set_callback(|_| refresh_copy_split_state());

    let mut split_bytes = input::Input::default()
        .with_pos(425, 290)
        .with_size(120, 20)
        .with_label("bytes");
    split_bytes.set_id("copy_split_bytes");
    split_bytes.set_label_size(12);
    split_bytes.set_text_size(12);
    split_bytes.set_align(enums::Align::Right);
    split_bytes.set_value(&DEFAULT_SPLIT_BYTES.to_string());
    split_bytes.deactivate();

    let mut split_help = button::Button::default()
        .with_pos(400, 290)
        .with_size(20, 20)
        .with_label("?");
    split_help.set_frame(enums::FrameType::FlatBox);
    split_help.set_down_frame(enums::FrameType::FlatBox);
    split_help.set_color(enums::Color::Selection);
    split_help.set_selection_color(enums::Color::Selection);
    split_help.set_label_font(enums::Font::HelveticaBold);
    split_help.set_label_size(11);
    split_help.set_label_color(enums::Color::Background2);
    split_help.set_tooltip("Click here for an explanation about file splitting.");
    split_help.set_callback(|_| {
        dialog::alert_default(
            "Splitting is approximate: parts end on audio-block boundaries. Use a size \
             larger than one block; the byte value counts audio data, not WAV headers.",
        );
    });

    let mut split_hint = fltk::frame::Frame::default()
        .with_pos(30, 318)
        .with_size(550, 17)
        .with_label(
            "Note: The actual file size will be a rough approximation of the requested split size.",
        );
    split_hint.set_frame(enums::FrameType::FlatBox);
    split_hint.set_color(enums::Color::Light2);
    split_hint.set_label_font(enums::Font::HelveticaItalic);
    split_hint.set_label_size(12);
    split_hint.set_align(enums::Align::Left | enums::Align::Inside);

    let mut transfer = button::Button::default()
        .with_pos(520, 430)
        .with_size(80, 20)
        .with_label("Transfer");
    transfer.set_id("copy_transfer");
    transfer.set_label_size(12);
    transfer.set_tooltip("Export the selected tracks to WAV files.");
    transfer.deactivate();
    transfer.set_callback(|_| copy_to_pc_ui());

    let mut help = button::Button::default()
        .with_pos(580, 430)
        .with_size(20, 20)
        .with_label("?");
    help.set_frame(enums::FrameType::FlatBox);
    help.set_down_frame(enums::FrameType::FlatBox);
    help.set_color(enums::Color::Selection);
    help.set_selection_color(enums::Color::Selection);
    help.set_label_font(enums::Font::HelveticaBold);
    help.set_label_size(11);
    help.set_label_color(enums::Color::Background2);
    help.set_tooltip("Click here for more information about Copy to PC.");
    help.set_callback(|_| {
        dialog::alert_default(
            "Copy to PC exports one mono WAV file per selected track, or a 32-bit float \
             stereo WAV when a Mixer checkbox is selected. Use the Project/Song tab to choose \
             the source. Splitting adds '_partN' before the extension; '<pn>', '<sn>', '<s#>', \
             '<t#>', '<vol>' and '<time>' are available in the filename template.",
        );
    });

    tab.end();
}

fn copy_source_label(catalog: &DriveCatalog) -> String {
    if catalog.path.as_os_str().is_empty() {
        return "(No drive selected)".to_owned();
    }
    let project_index = choice_value("project_name").max(0) as usize;
    let Some(project) = catalog.projects.get(project_index) else {
        return "(No project selected)".to_owned();
    };
    let song_value = choice_value("song_name");
    if song_value <= 0 {
        return "(All songs in the current project)".to_owned();
    }
    project.songs.get((song_value - 1) as usize).map_or_else(
        || "(No song selected)".to_owned(),
        |song| format!("{} / {}", project.name, song.name),
    )
}

fn refresh_copy_source() {
    let catalog = stored_catalog();
    let label = catalog
        .as_ref()
        .map_or_else(|| "(No drive selected)".to_owned(), copy_source_label);
    set_output("copy_source", &label);
    let active = catalog
        .is_some_and(|value| !value.path.as_os_str().is_empty() && !value.projects.is_empty());
    set_button_active("copy_transfer", active);
    refresh_copy_range();
}

const HD24_TO_HD24_CREATE_SONG: &str = "-- Create new song --";

fn hd24_to_hd24_source_labels() -> [String; 3] {
    let mut labels = [
        "(No drive selected)".to_owned(),
        "(No project selected)".to_owned(),
        "(No song selected)".to_owned(),
    ];
    let Some(catalog) = stored_catalog() else {
        return labels;
    };
    if catalog.path.as_os_str().is_empty() {
        return labels;
    }
    if let Some(index) = active_drive() {
        labels[0] = format!("Drive {}", index + 1);
    }
    let project_index = choice_value("project_name").max(0) as usize;
    let Some(project) = catalog.projects.get(project_index) else {
        return labels;
    };
    labels[1] = project.name.clone();
    let song_index = choice_value("song_name");
    if song_index <= 0 {
        labels[2] = "-- All songs --".to_owned();
        return labels;
    }
    if let Some(song) = project.songs.get((song_index - 1) as usize) {
        labels[2] = song.name.clone();
    }
    labels
}

fn refresh_hd24_to_hd24_sources() {
    let [drive, project, song] = hd24_to_hd24_source_labels();
    set_output("hd24_to_hd24_source_drive", &drive);
    set_output("hd24_to_hd24_source_project", &project);
    set_output("hd24_to_hd24_source_song", &song);
}

fn hd24_to_hd24_drive_entries(catalog: Option<&DriveCatalog>) -> Vec<(usize, DriveSource)> {
    let mut entries: Vec<(usize, DriveSource)> = (0..DRIVE_COUNT)
        .filter_map(|index| drive_source(index).map(|source| (index, source)))
        .filter(|(_, source)| !source.path.as_os_str().is_empty())
        .collect();
    if let Some(catalog) = catalog.filter(|catalog| !catalog.path.as_os_str().is_empty())
        && !entries
            .iter()
            .any(|(_, source)| source.path == catalog.path)
    {
        let index = active_drive()
            .or_else(|| drive_slot_for_path(&catalog.path))
            .unwrap_or(0);
        entries.retain(|(entry_index, _)| *entry_index != index);
        entries.push((index, DriveSource::from_catalog(catalog)));
    }
    entries.sort_by_key(|(index, _)| *index);
    entries
}

fn hd24_to_hd24_drive_label(index: usize) -> String {
    format!("Drive {}", index + 1)
}

fn parse_hd24_to_hd24_drive_label(label: &str) -> Option<usize> {
    label
        .strip_prefix("Drive ")
        .and_then(|number| number.parse::<usize>().ok())
        .and_then(|number| number.checked_sub(1))
}

fn selected_choice_text(choice: &menu::Choice) -> Option<String> {
    let value = choice.value();
    if choice.size() == 0 || value < 0 || value >= choice.size() {
        return None;
    }
    choice.text(value)
}

fn selected_hd24_to_hd24_target_drive() -> Option<(usize, DriveSource)> {
    let choice = app::widget_from_id::<menu::Choice>("hd24_to_hd24_target_drive")?;
    let index = parse_hd24_to_hd24_drive_label(&selected_choice_text(&choice)?)?;
    let catalog = stored_catalog();
    hd24_to_hd24_drive_entries(catalog.as_ref())
        .into_iter()
        .find(|(entry_index, _)| *entry_index == index)
}

fn open_hd24_to_hd24_target_catalog(source: &DriveSource) -> Option<DriveCatalog> {
    if let Some(catalog) = stored_catalog()
        && catalog.path == source.path
    {
        return Some(catalog);
    }
    DriveCatalog::open_with_options(&source.path, source.open_options()).ok()
}

fn selected_hd24_to_hd24_target_catalog() -> Option<DriveCatalog> {
    let (_, source) = selected_hd24_to_hd24_target_drive()?;
    open_hd24_to_hd24_target_catalog(&source)
}

fn refresh_hd24_to_hd24_target_drives(reset_selection: bool) {
    let Some(mut choice) = app::widget_from_id::<menu::Choice>("hd24_to_hd24_target_drive") else {
        return;
    };
    let previous = if reset_selection {
        None
    } else {
        selected_choice_text(&choice).and_then(|label| parse_hd24_to_hd24_drive_label(&label))
    };
    let catalog = stored_catalog();
    let entries = hd24_to_hd24_drive_entries(catalog.as_ref());
    choice.clear();
    if entries.is_empty() {
        choice.deactivate();
        refresh_hd24_to_hd24_target_projects_inner(true);
        return;
    }
    for (index, _) in &entries {
        choice.add_choice(&hd24_to_hd24_drive_label(*index));
    }
    choice.activate();
    let active = active_drive();
    let selected = previous
        .and_then(|index| {
            entries
                .iter()
                .position(|(entry_index, _)| *entry_index == index)
        })
        .or_else(|| {
            entries
                .iter()
                .position(|(entry_index, _)| Some(*entry_index) != active)
        })
        .unwrap_or(0);
    choice.set_value(selected as i32);
    let drive_changed = previous != Some(entries[selected].0);
    refresh_hd24_to_hd24_target_projects_inner(drive_changed);
}

pub(crate) fn refresh_hd24_to_hd24_target_projects() {
    refresh_hd24_to_hd24_target_projects_inner(true);
}

fn refresh_hd24_to_hd24_target_projects_inner(reset_selection: bool) {
    let Some(mut choice) = app::widget_from_id::<menu::Choice>("hd24_to_hd24_target_project")
    else {
        return;
    };
    let previous = if reset_selection {
        None
    } else {
        choice_value_opt("hd24_to_hd24_target_project")
    };
    choice.clear();
    let Some(catalog) = selected_hd24_to_hd24_target_catalog() else {
        choice.deactivate();
        refresh_hd24_to_hd24_target_songs_inner(true);
        return;
    };
    if catalog.projects.is_empty() {
        choice.deactivate();
        refresh_hd24_to_hd24_target_songs_inner(true);
        return;
    }
    for project in &catalog.projects {
        choice.add_choice(&project.name);
    }
    choice.activate();
    let selected = previous
        .filter(|index| *index < catalog.projects.len())
        .unwrap_or(0);
    choice.set_value(selected as i32);
    refresh_hd24_to_hd24_target_songs_inner(reset_selection || previous != Some(selected));
}

pub(crate) fn refresh_hd24_to_hd24_target_songs() {
    refresh_hd24_to_hd24_target_songs_inner(true);
}

fn refresh_hd24_to_hd24_target_songs_inner(reset_selection: bool) {
    let Some(mut choice) = app::widget_from_id::<menu::Choice>("hd24_to_hd24_target_song") else {
        return;
    };
    let previous = if reset_selection {
        None
    } else {
        choice_value_opt("hd24_to_hd24_target_song")
    };
    choice.clear();
    let Some(catalog) = selected_hd24_to_hd24_target_catalog() else {
        choice.deactivate();
        return;
    };
    let Some(project_index) = choice_value_opt("hd24_to_hd24_target_project") else {
        choice.deactivate();
        return;
    };
    let Some(project) = catalog.projects.get(project_index) else {
        choice.deactivate();
        return;
    };
    choice.add_choice(HD24_TO_HD24_CREATE_SONG);
    for (index, song) in project.songs.iter().enumerate() {
        choice.add_choice(&format!("{}: {}", index + 1, song.name));
    }
    choice.activate();
    let default = if project.songs.is_empty() { 0 } else { 1 };
    let selected = previous
        .filter(|index| *index <= project.songs.len())
        .unwrap_or(default);
    choice.set_value(selected as i32);
}

fn refresh_hd24_to_hd24_targets() {
    refresh_hd24_to_hd24_sources();
    refresh_hd24_to_hd24_target_drives(false);
}

fn hd24_to_hd24_required_bytes(song: &SongCatalog) -> u64 {
    let bytes_per_sample = match song.bit_depth {
        16 => 2u64,
        32 => 4u64,
        _ => 3u64,
    };
    let wamples = song.locate_point_wamples.last().copied().unwrap_or(0);
    u64::from(wamples)
        .saturating_mul(bytes_per_sample)
        .saturating_mul(u64::from(song.logical_channels))
}

fn hd24_to_hd24_same_drive(left: &Path, right: &Path) -> bool {
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

fn hd24_to_hd24_source_selection() -> Option<(DriveCatalog, usize, Vec<usize>)> {
    let Some(catalog) = stored_catalog() else {
        set_output("status_message", "No drive selected for HD24 to HD24 copy");
        return None;
    };
    if catalog.path.as_os_str().is_empty() {
        set_output("status_message", "No drive selected for HD24 to HD24 copy");
        return None;
    }
    let project_index = choice_value("project_name").max(0) as usize;
    let Some(project) = catalog.projects.get(project_index) else {
        set_output(
            "status_message",
            "No source project selected for HD24 to HD24 copy",
        );
        return None;
    };
    let song_choice = choice_value("song_name");
    let songs = if song_choice > 0 {
        vec![song_choice as usize]
    } else {
        (1..=project.songs.len()).collect()
    };
    if songs.is_empty() {
        set_output(
            "status_message",
            "No source songs selected for HD24 to HD24 copy",
        );
        return None;
    }
    Some((catalog, project_index, songs))
}

struct Hd24CopyJob {
    source_song: usize,
    target_song: Option<usize>,
}

fn copy_hd24_to_hd24_ui() {
    let Some((source_catalog, source_project, source_songs)) = hd24_to_hd24_source_selection()
    else {
        return;
    };
    let Some((target_index, target_source)) = selected_hd24_to_hd24_target_drive() else {
        set_output(
            "status_message",
            "No target drive selected for HD24 to HD24 copy",
        );
        return;
    };
    if hd24_to_hd24_same_drive(&source_catalog.path, &target_source.path) {
        set_output(
            "status_message",
            "Source and target drives must differ for HD24 to HD24 copy",
        );
        return;
    }
    if !require_write_mode() {
        return;
    }
    let Some(target_catalog) = open_hd24_to_hd24_target_catalog(&target_source) else {
        set_output(
            "status_message",
            "Cannot open target drive for HD24 to HD24 copy",
        );
        return;
    };
    if target_catalog.header_path.is_some() || target_catalog.forced {
        dialog::alert_default(RECOVERY_WRITE_MESSAGE);
        return;
    }
    let Some(target_project_index) = choice_value_opt("hd24_to_hd24_target_project") else {
        set_output(
            "status_message",
            "No target project selected for HD24 to HD24 copy",
        );
        return;
    };
    let Some(target_project) = target_catalog.projects.get(target_project_index) else {
        set_output(
            "status_message",
            "No target project selected for HD24 to HD24 copy",
        );
        return;
    };
    let all_songs = choice_value("song_name") <= 0;
    let target_song_choice = choice_value_opt("hd24_to_hd24_target_song").unwrap_or(0);
    let existing_target = if all_songs {
        None
    } else if target_song_choice > 0 {
        if target_project.songs.get(target_song_choice - 1).is_none() {
            set_output(
                "status_message",
                "No target song selected for HD24 to HD24 copy",
            );
            return;
        }
        Some(target_song_choice)
    } else {
        None
    };
    let Some(source_project_catalog) = source_catalog.projects.get(source_project) else {
        set_output(
            "status_message",
            "No source project selected for HD24 to HD24 copy",
        );
        return;
    };
    let required = source_songs
        .iter()
        .filter_map(|index| source_project_catalog.songs.get(index - 1))
        .fold(0u64, |total, song| {
            total.saturating_add(hd24_to_hd24_required_bytes(song))
        });
    let free = target_catalog.free_bytes();
    if free < required {
        set_output(
            "status_message",
            &format!(
                "Not enough free space on target drive: need {required} bytes, {free} available"
            ),
        );
        return;
    }
    if let Some(target_song) = existing_target {
        let name = &target_project.songs[target_song - 1].name;
        let message = format!("Reset target song '{name}' and overwrite it?");
        if dialog::choice2_default(&message, "&Reset", "&Cancel", "") != Some(0) {
            set_output("status_message", "Transfer cancelled");
            return;
        }
    }
    let jobs: Vec<Hd24CopyJob> = source_songs
        .iter()
        .map(|index| Hd24CopyJob {
            source_song: *index,
            target_song: existing_target,
        })
        .collect();
    let controller = begin_transfer("HD24 to HD24");
    let base = Cell::new(0u64);
    let mut copied = 0usize;
    let mut errors = Vec::new();
    for job in jobs {
        if controller.is_cancelled() {
            break;
        }
        let Some(source_song) = source_project_catalog.songs.get(job.source_song - 1) else {
            break;
        };
        let target_song = match job.target_song {
            Some(index) => index,
            None => match create_song(
                &target_source.path,
                target_project_index + 1,
                &source_song.name,
                source_song.sample_rate,
                source_song.logical_channels,
            ) {
                Ok(index) => index,
                Err(error) => {
                    errors.push(format!("'{}': {error}", source_song.name));
                    continue;
                }
            },
        };
        let start = base.get();
        let progress = |value: &TransferProgress| {
            report_transfer_progress(&TransferProgress {
                completed_bytes: start.saturating_add(value.completed_bytes),
                total_bytes: required,
            });
        };
        let request = SongCopyRequest {
            source_image: &source_catalog.path,
            source_project: source_project + 1,
            source_song: job.source_song,
            target_image: &target_source.path,
            target_project: target_project_index + 1,
            target_song,
        };
        let result = copy_song(request, Some(&progress), Some(&controller));
        match result {
            Ok(report) => {
                copied += 1;
                base.set(start.saturating_add(report.bytes));
            }
            Err(SongCopyError::Cancelled) => break,
            Err(error) => errors.push(format!("'{}': {error}", source_song.name)),
        }
    }
    end_transfer();
    if stored_catalog().is_some_and(|catalog| catalog.path == target_source.path) {
        refresh_catalog(&target_source.path);
    }
    refresh_hd24_to_hd24_targets();
    update_snapshot();
    if controller.is_cancelled() {
        set_output("status_message", "Transfer cancelled");
        return;
    }
    let destination = target_project.name.clone();
    if errors.is_empty() {
        set_output(
            "status_message",
            &format!(
                "Copied {copied} song(s) to Drive {} / {destination}",
                target_index + 1
            ),
        );
        return;
    }
    set_output(
        "status_message",
        &format!(
            "Copied {copied} song(s) to Drive {} / {destination}, {} failed: {}",
            target_index + 1,
            errors.len(),
            errors.join("; ")
        ),
    );
}

fn copy_range_points(song: &SongCatalog) -> Vec<(String, u32)> {
    let mut points = Vec::new();
    if song.locate_point_wamples.first().copied() != Some(0) {
        points.push(("START".to_owned(), 0));
    }
    for (label, wample) in song.locate_points.iter().zip(&song.locate_point_wamples) {
        points.push((label.clone(), *wample));
    }
    points
}

fn selected_copy_range_points() -> Vec<(String, u32)> {
    stored_catalog()
        .and_then(|catalog| {
            let project_index = choice_value("project_name").max(0) as usize;
            let song_value = choice_value("song_name");
            if song_value <= 0 {
                return None;
            }
            catalog
                .projects
                .get(project_index)
                .and_then(|project| project.songs.get((song_value - 1) as usize))
                .map(copy_range_points)
        })
        .unwrap_or_default()
}

fn refresh_copy_range() {
    let (Some(mut from), Some(mut to)) = (
        app::widget_from_id::<menu::Choice>("copy_from"),
        app::widget_from_id::<menu::Choice>("copy_to"),
    ) else {
        return;
    };
    from.clear();
    to.clear();
    let points = selected_copy_range_points();
    if points.is_empty() {
        from.deactivate();
        to.deactivate();
        return;
    }
    for (label, _) in &points {
        from.add_choice(label);
        to.add_choice(label);
    }
    from.activate();
    to.activate();
    from.set_value(0);
    to.set_value((points.len() - 1) as i32);
}

fn selected_copy_range() -> (Option<u32>, Option<u32>) {
    let points = selected_copy_range_points();
    if points.is_empty() {
        return (None, None);
    }
    let selected = |id: &str| {
        let widget = app::widget_from_id::<menu::Choice>(id)?;
        if !widget.active() || widget.value() < 0 {
            return None;
        }
        points
            .get(widget.value() as usize)
            .map(|(_, wample)| *wample)
    };
    (selected("copy_from"), selected("copy_to"))
}

fn open_range_dialog() {
    let mut dialog = fluid_ui::dialog_fromto::make_window();
    let points = selected_copy_range_points();
    if points.is_empty() {
        dialog.rangewindow.hide();
        set_output("status_message", "No locate points for range selection");
        return;
    }
    for (label, _) in &points {
        dialog.fromloc.add_choice(label);
        dialog.toloc.add_choice(label);
    }
    dialog.fromloc.set_value(choice_value("copy_from").max(0));
    dialog.toloc.set_value(choice_value("copy_to").max(0));

    let mut rangewindow = dialog.rangewindow.clone();
    let fromloc = dialog.fromloc.clone();
    let toloc = dialog.toloc.clone();
    dialog.button_ok.set_callback(move |_| {
        if let (Some(mut from), Some(mut to)) = (
            app::widget_from_id::<menu::Choice>("copy_from"),
            app::widget_from_id::<menu::Choice>("copy_to"),
        ) {
            from.set_value(fromloc.value());
            to.set_value(toloc.value());
        }
        rangewindow.hide();
    });
    let mut rangewindow_cancel = dialog.rangewindow.clone();
    dialog
        .button_cancel
        .set_callback(move |_| rangewindow_cancel.hide());
}

fn selected_copy_tracks() -> Vec<bool> {
    (0..MAX_TRACKS)
        .map(|index| {
            let id = format!("copy_track_{:02}", index + 1);
            app::widget_from_id::<button::CheckButton>(&id).is_some_and(|widget| widget.value())
        })
        .collect()
}

fn set_copy_tracks(selection: &TrackSelection) {
    let invert = matches!(selection, TrackSelection::Invert);
    let selected: Vec<bool> = match selection {
        TrackSelection::All => vec![true; MAX_TRACKS],
        TrackSelection::None => vec![false; MAX_TRACKS],
        TrackSelection::Invert => Vec::new(),
        TrackSelection::List(numbers) => {
            let mut values = vec![false; MAX_TRACKS];
            for number in numbers {
                let index = number.saturating_sub(1) as usize;
                if let Some(value) = values.get_mut(index) {
                    *value = true;
                }
            }
            values
        }
    };
    for index in 0..MAX_TRACKS {
        let id = format!("copy_track_{:02}", index + 1);
        let Some(mut widget) = app::widget_from_id::<button::CheckButton>(&id) else {
            continue;
        };
        let value = if invert {
            !widget.value()
        } else {
            selected.get(index).copied().unwrap_or(false)
        };
        widget.set_value(value);
    }
}

fn refresh_copy_split_state() {
    let enabled = app::widget_from_id::<button::CheckButton>("copy_autosplit")
        .is_some_and(|widget| widget.value());
    if let Some(mut choice) = app::widget_from_id::<menu::Choice>("copy_split_choice") {
        if enabled {
            choice.activate();
        } else {
            choice.deactivate();
        }
    }
    let user_defined = enabled
        && app::widget_from_id::<menu::Choice>("copy_split_choice")
            .is_some_and(|widget| widget.value() == USER_SPLIT_INDEX);
    if let Some(mut input) = app::widget_from_id::<input::Input>("copy_split_bytes") {
        if user_defined {
            input.activate();
        } else {
            input.deactivate();
        }
    }
}

fn refresh_copy_mix_state() {
    let mixed = ["copy_mix_left", "copy_mix_right"].iter().any(|id| {
        app::widget_from_id::<button::CheckButton>(id).is_some_and(|widget| widget.value())
    });
    for index in 0..MAX_TRACKS {
        let id = format!("copy_track_{:02}", index + 1);
        if let Some(mut widget) = app::widget_from_id::<button::CheckButton>(&id) {
            if mixed {
                widget.deactivate();
            } else {
                widget.activate();
            }
        }
    }
    if let Some(mut widget) = app::widget_from_id::<button::Button>("copy_invert_tracks") {
        if mixed {
            widget.deactivate();
        } else {
            widget.activate();
        }
    }
    if let Some(mut widget) = app::widget_from_id::<menu::Choice>("copy_format") {
        if mixed {
            widget.deactivate();
        } else {
            widget.activate();
        }
    }
}

fn set_copy_split(bytes: Option<u64>) {
    if let Some(mut widget) = app::widget_from_id::<button::CheckButton>("copy_autosplit") {
        widget.set_value(bytes.is_some());
    }
    let size = bytes.unwrap_or(DEFAULT_SPLIT_BYTES);
    if let Some(mut choice) = app::widget_from_id::<menu::Choice>("copy_split_choice") {
        let index = SPLIT_SIZES
            .iter()
            .position(|value| *value == size)
            .map_or(USER_SPLIT_INDEX, |position| position as i32);
        choice.set_value(index);
    }
    set_input("copy_split_bytes", &size.to_string());
    refresh_copy_split_state();
}

fn set_copy_mix(selection: MixdownSelection) {
    let (left, right) = match selection {
        MixdownSelection::None => (false, false),
        MixdownSelection::Left => (true, false),
        MixdownSelection::Right => (false, true),
        MixdownSelection::Both => (true, true),
    };
    if let Some(mut widget) = app::widget_from_id::<button::CheckButton>("copy_mix_left") {
        widget.set_value(left);
    }
    if let Some(mut widget) = app::widget_from_id::<button::CheckButton>("copy_mix_right") {
        widget.set_value(right);
    }
    refresh_copy_mix_state();
}

fn refresh_copy_rate_state() {
    let checked = app::widget_from_id::<button::CheckButton>("copy_custom_rate")
        .is_some_and(|widget| widget.value());
    if let Some(mut input) = app::widget_from_id::<input::Input>("copy_sample_rate") {
        if checked {
            input.activate();
        } else {
            input.deactivate();
        }
    }
}

fn input_value(id: &str) -> String {
    app::widget_from_id::<input::Input>(id).map_or_else(String::new, |widget| widget.value())
}

fn set_input(id: &str, value: &str) {
    if let Some(mut widget) = app::widget_from_id::<input::Input>(id) {
        widget.set_value(value);
    }
}

fn update_project_dir_from_widget() {
    let normalized = normalize_directory_path(&input_value("copy_project_dir"));
    set_input("copy_project_dir", &normalized);
    settings::remember_project_dir(&normalized);
}

fn go_to_locate_point() {
    let Some((_catalog, _project_index, _song_index, song)) = selected_song("seek to locate point")
    else {
        return;
    };
    let Some(index) = choice_value_opt("song_locate_points") else {
        return;
    };
    let Some(wample) = song.locate_point_wamples.get(index).copied() else {
        set_output(
            "status_message",
            "The selected locate point has no position.",
        );
        return;
    };
    apply_recorder_command(RecorderCommand::Seek(wample));
}

fn update_locate_controls() {
    let active =
        choice_value_opt("song_locate_points").is_some_and(|index| index < LOCATE_POINT_COUNT);
    set_button_active("song_edit_locate", active);
}

fn edit_locate_point_ui() {
    let Some((catalog, project_index, song_index, song)) = selected_song("edit locate point")
    else {
        return;
    };
    let Some(locate_index) = choice_value_opt("song_locate_points") else {
        return;
    };
    if locate_index >= LOCATE_POINT_COUNT {
        return;
    }
    if song.write_protected {
        dialog::alert_default("The selected song is write protected.");
        return;
    }
    let wamples = song
        .locate_point_wamples
        .get(locate_index)
        .copied()
        .unwrap_or(0);
    let name = song
        .locate_point_names
        .get(locate_index)
        .map_or("", String::as_str);
    let max_wamples = song.locate_point_wamples.last().copied().unwrap_or(wamples);
    let Some(result) =
        locate_edit::show(locate_index, wamples, name, max_wamples, song.sample_rate)
    else {
        return;
    };
    apply_locate_edit_result(&catalog, project_index, song_index, locate_index, result);
}

fn current_song_wample() -> u32 {
    playback_renderer_state()
        .map(|state| state.position_wample)
        .unwrap_or_else(|| recorder::state().position_wample)
}

fn refresh_locate_point_ui(
    catalog: &DriveCatalog,
    project_index: usize,
    song_index: usize,
    locate_index: usize,
) -> Option<SongCatalog> {
    let _ = playback_stop();
    let song = catalog
        .projects
        .get(project_index)?
        .songs
        .get(song_index.checked_sub(1)?)?
        .clone();
    set_choice_value("project_name", project_index as i32);
    set_choice_value("song_name", song_index as i32);
    populate_locate_points(&song.locate_points);
    set_choice_value("song_locate_points", locate_index as i32);
    update_locate_controls();
    let wamples = song.locate_point_wamples.last().copied().unwrap_or(0);
    recorder::update_song_locate_points(
        &song.name,
        song.sample_rate,
        wamples,
        song_index as u32,
        song.logical_channels,
        song.write_protected,
        &song.locate_point_wamples,
    );
    update_snapshot();
    Some(song)
}

fn set_song_locate_with_undo_stack(
    path: &Path,
    project: usize,
    song: usize,
    locate_index: usize,
    wamples: u32,
) -> Result<u32, hd24_rust::SectorError> {
    let mut state = undo_state();
    if let Some(entry) = state.as_mut()
        && entry.path == path
    {
        return entry.stack.with_baseline_active(|stack| {
            hd24_rust::set_song_locate_position_with_source(
                stack,
                project,
                song,
                locate_index,
                wamples,
            )
        });
    }
    drop(state);
    hd24_rust::set_song_locate_position(path, project, song, locate_index, wamples)
}

fn set_song_locate_point_with_undo_stack(
    path: &Path,
    project: usize,
    song: usize,
    locate_index: usize,
    wamples: u32,
    name: &str,
) -> Result<u32, hd24_rust::SectorError> {
    let mut state = undo_state();
    if let Some(entry) = state.as_mut()
        && entry.path == path
    {
        return entry.stack.with_baseline_active(|stack| {
            hd24_rust::set_song_locate_point_with_source(
                stack,
                project,
                song,
                locate_index,
                wamples,
                name,
            )
        });
    }
    drop(state);
    hd24_rust::set_song_locate_point(path, project, song, locate_index, wamples, name)
}

fn set_edit_locate_ui(locate_index: usize) {
    let Some((catalog, project_index, song_index, song)) = selected_song("set edit point") else {
        return;
    };
    if song.write_protected {
        dialog::alert_default("The selected song is write protected.");
        return;
    }
    if !require_write_mode() {
        return;
    }
    let wamples = current_song_wample();
    if let Err(error) = set_song_locate_with_undo_stack(
        &catalog.path,
        project_index + 1,
        song_index,
        locate_index,
        wamples,
    ) {
        dialog::alert_default(&format!("Cannot set edit point: {error}"));
        return;
    }
    let reloaded = match reload_catalog_without_ui(&catalog.path) {
        Ok(catalog) => catalog,
        Err(error) => {
            dialog::alert_default(&format!("Cannot reopen catalog: {error}"));
            return;
        }
    };
    let Some(song) = refresh_locate_point_ui(&reloaded, project_index, song_index, locate_index)
    else {
        dialog::alert_default("Selected song is missing after setting the edit point.");
        return;
    };
    let label = if locate_index == LOCATE_EDIT_IN {
        "Edit start"
    } else {
        "Edit end"
    };
    let timecode = hd24_rust::catalog::format_wamples_timecode(wamples, song.sample_rate.max(1));
    set_output("status_message", &format!("{label} set to {timecode}"));
    update_snapshot();
}

fn apply_locate_edit_result(
    catalog: &DriveCatalog,
    project_index: usize,
    song_index: usize,
    locate_index: usize,
    result: locate_edit::LocateEditResult,
) {
    if !require_write_mode() {
        return;
    }
    if let Err(error) = set_song_locate_point_with_undo_stack(
        &catalog.path,
        project_index + 1,
        song_index,
        locate_index,
        result.wamples,
        &result.name,
    ) {
        dialog::alert_default(&format!("Cannot edit locate point: {error}"));
        return;
    }
    let reloaded = match reload_catalog_without_ui(&catalog.path) {
        Ok(catalog) => catalog,
        Err(error) => {
            dialog::alert_default(&format!("Cannot reopen catalog: {error}"));
            return;
        }
    };
    if refresh_locate_point_ui(&reloaded, project_index, song_index, locate_index).is_none() {
        dialog::alert_default("Selected song is missing after editing the locate point.");
        return;
    }
    if result.use_as_range {
        if locate_index == LOCATE_LOOP_START {
            set_copy_range_endpoint("copy_from", result.wamples);
        }
        if locate_index == LOCATE_LOOP_END {
            set_copy_range_endpoint("copy_to", result.wamples);
        }
    }
    update_snapshot();
}

fn set_copy_range_endpoint(id: &str, wamples: u32) {
    let points = selected_copy_range_points();
    if let Some(index) = points.iter().position(|(_, value)| *value == wamples) {
        set_choice_value(id, index as i32);
    }
}

fn selected_copy_format() -> CopyFormat {
    let format_index = choice_value("copy_format").max(0) as usize;
    CopyFormat::ALL
        .get(format_index)
        .copied()
        .unwrap_or(CopyFormat::Wav24)
}

fn copy_options_from_widgets() -> Result<CopyOptions, String> {
    let output_dir = PathBuf::from(input_value("copy_project_dir"));
    let project = choice_value("project_name").max(0) as usize + 1;
    let song_value = choice_value("song_name");
    let song = (song_value > 0).then_some(song_value as usize);
    let (start_wample, end_wample) = selected_copy_range();
    let format = selected_copy_format();
    let mut sample_rate = None;
    let custom = app::widget_from_id::<button::CheckButton>("copy_custom_rate")
        .is_some_and(|widget| widget.value());
    if custom {
        let text = input_value("copy_sample_rate");
        let rate = text
            .trim()
            .parse::<u32>()
            .map_err(|_| format!("Invalid sample rate: {text}"))?;
        if rate == 0 {
            return Err("Sample rate must be greater than zero".to_owned());
        }
        sample_rate = Some(rate);
    }
    let autosplit = app::widget_from_id::<button::CheckButton>("copy_autosplit")
        .is_some_and(|widget| widget.value());
    let split_index = choice_value("copy_split_choice").max(0);
    let max_split_bytes = if split_index == USER_SPLIT_INDEX {
        let text = input_value("copy_split_bytes");
        let bytes = text
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("Invalid split size: {text}"))?;
        if bytes == 0 {
            return Err("Split size must be greater than zero".to_owned());
        }
        bytes
    } else {
        SPLIT_SIZES
            .get(split_index as usize)
            .copied()
            .unwrap_or(DEFAULT_SPLIT_BYTES)
    };
    let mix_left = app::widget_from_id::<button::CheckButton>("copy_mix_left")
        .is_some_and(|widget| widget.value());
    let mix_right = app::widget_from_id::<button::CheckButton>("copy_mix_right")
        .is_some_and(|widget| widget.value());
    Ok(CopyOptions {
        project,
        song,
        tracks: selected_copy_tracks(),
        output_dir,
        format,
        start_wample,
        end_wample,
        sample_rate,
        autosplit,
        max_split_bytes,
        mix_left,
        mix_right,
        filename_format: settings::filename_format_or_default(&settings::options().filename_format),
        mixer: Some(mixer::state()),
        ..CopyOptions::default()
    })
}

fn copy_to_pc_ui() {
    let Some(catalog) = stored_catalog() else {
        set_output("status_message", "No drive selected");
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        set_output("status_message", "No drive selected");
        return;
    }
    let Ok(options) = copy_options_from_widgets() else {
        set_output("status_message", "Invalid Copy to PC settings");
        return;
    };
    let Ok(plan) = plan_copy(&catalog.path, &options) else {
        set_output(
            "status_message",
            "Nothing to copy for the current selection",
        );
        return;
    };
    let overwrite = if plan.iter().any(|file| file.path.exists()) {
        dialog::choice2_default(
            "Some WAV files already exist. Replace them?",
            "&Replace",
            "&Cancel",
            "",
        ) == Some(0)
    } else {
        true
    };
    if !overwrite {
        set_output("status_message", "Transfer cancelled");
        return;
    }
    copy_to_pc_run(&catalog.path, &options, overwrite);
}

fn copy_to_pc_run(image: &Path, options: &CopyOptions, overwrite: bool) {
    let controller = begin_transfer("Copy to PC");
    let progress = |value: &TransferProgress| report_transfer_progress(value);
    let result = transfer_copy_to_pc(
        image,
        options,
        overwrite,
        Some(&progress),
        Some(&controller),
    );
    end_transfer();
    match result {
        Ok(report) => set_output(
            "status_message",
            &format!(
                "Exported {} file(s), {} bytes, to {}",
                report.files.len(),
                report.bytes,
                options.output_dir.display()
            ),
        ),
        Err(TransferError::Cancelled) => set_output("status_message", "Transfer cancelled"),
        Err(error) => set_output("status_message", &format!("Transfer failed: {error}")),
    }
    update_snapshot();
}

struct ToHd24Entry {
    track: u32,
    source: PathBuf,
    action: u32,
}

enum ToHd24Outcome {
    Imported,
    Striped,
    Erased,
}

fn copy_to_hd24_summary(imported: usize, striped: usize, erased: usize) -> String {
    if striped == 0 {
        return format!("Copied to HD24: {imported} imported, {erased} erased");
    }
    format!("Copied to HD24: {imported} imported, {striped} striped, {erased} erased")
}

fn to_hd24_file_id(track: u32) -> String {
    format!("to_hd24_file_{track:02}")
}

fn to_hd24_action_id(track: u32) -> String {
    format!("to_hd24_action_{track:02}")
}

fn to_hd24_file(track: u32) -> String {
    app::widget_from_id::<output::Output>(&to_hd24_file_id(track))
        .map_or_else(String::new, |widget| widget.value())
}

fn set_to_hd24_file(track: u32, path: &Path) {
    set_output(&to_hd24_file_id(track), &path.to_string_lossy());
}

fn set_to_hd24_action(track: u32, action: u32) {
    if action > 26 {
        return;
    }
    if let Some(mut choice) = app::widget_from_id::<menu::Choice>(&to_hd24_action_id(track)) {
        choice.set_value(action as i32);
    }
}

fn choose_to_hd24_file() {
    let mut chooser =
        dialog::NativeFileChooser::new(dialog::NativeFileChooserType::BrowseMultiFile);
    chooser.set_filter("*.wav");
    if let Some(dir) = settings::last_dir("to_hd24_wav") {
        let _ = chooser.set_directory(&dir);
    }
    match chooser.try_show() {
        Ok(dialog::NativeFileChooserAction::Success) => {
            let paths = chooser.filenames();
            if let Some(path) = paths.first() {
                settings::remember_path_dir("to_hd24_wav", path);
            }
            insert_to_hd24_files(&paths);
        }
        Ok(_) => {}
        Err(error) => set_output(
            "status_message",
            &format!("Cannot open Copy to HD24 file chooser: {error}"),
        ),
    }
}

fn insert_to_hd24_files(paths: &[PathBuf]) {
    let mut inserted = 0;
    for path in paths.iter().filter(|path| !path.as_os_str().is_empty()) {
        let Some(track) = (1..=MAX_TRACKS).find(|track| to_hd24_file(*track as u32).is_empty())
        else {
            set_output(
                "status_message",
                &format!("Added {inserted} file(s); all {MAX_TRACKS} Copy to HD24 tracks are full"),
            );
            return;
        };
        set_to_hd24_file(track as u32, path);
        inserted += 1;
    }
    set_output("status_message", &format!("Added {inserted} file(s)"));
}

fn clear_to_hd24_files() {
    for track in 1..=MAX_TRACKS {
        set_output(&to_hd24_file_id(track as u32), "");
    }
    set_output("status_message", "Cleared Copy to HD24 track list");
}

fn transfer_settings() -> TransferSettings {
    let store = TRANSFER_SETTINGS.get_or_init(|| Mutex::new(TransferSettings::default()));
    match store.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => TransferSettings::default(),
    }
}

fn set_transfer_settings(settings: TransferSettings) {
    let store = TRANSFER_SETTINGS.get_or_init(|| Mutex::new(TransferSettings::default()));
    if let Ok(mut guard) = store.lock() {
        *guard = settings;
    }
}

fn set_transfer_image(path: PathBuf, volume: String, project: String) {
    let mut settings = transfer_settings();
    settings.image = Some(path.clone());
    settings.volume_name = volume;
    settings.project_name = project;
    set_transfer_settings(settings);
    set_output(
        "status_message",
        &format!("Transfer image set to {}", path.display()),
    );
    update_snapshot();
}

fn set_transfer_song(name: String, rate: u32, tracks: u32) {
    let mut settings = transfer_settings();
    settings.song_name = name;
    settings.sample_rate = rate;
    settings.logical_tracks = tracks;
    set_transfer_settings(settings);
    set_output(
        "status_message",
        &format!("Transfer song set to {rate} Hz, {tracks} tracks"),
    );
    update_snapshot();
}

fn set_transfer_copies(copies: u32) {
    let mut settings = transfer_settings();
    settings.copies = copies;
    set_transfer_settings(settings);
    set_output(
        "status_message",
        &format!("Transfer image sized for {copies} copies"),
    );
    update_snapshot();
}

fn load_transfer_list(path: PathBuf) {
    match read_track_list(&path) {
        Ok(sources) => {
            let mut settings = transfer_settings();
            settings.list = Some(path.clone());
            settings.sources = sources.clone();
            set_transfer_settings(settings);
            clear_to_hd24_files();
            for (index, source) in sources.iter().enumerate().take(MAX_TRACKS) {
                let track = index as u32 + 1;
                set_to_hd24_file(track, source);
                set_to_hd24_action(track, 2);
            }
            set_output(
                "status_message",
                &format!("Loaded {} tracks from {}", sources.len(), path.display()),
            );
        }
        Err(error) => set_output(
            "status_message",
            &format!("Cannot load transfer list: {error}"),
        ),
    }
    update_snapshot();
}

fn set_transfer_overwrite(overwrite: bool) {
    let mut settings = transfer_settings();
    settings.overwrite = overwrite;
    set_transfer_settings(settings);
    set_output(
        "status_message",
        &format!(
            "Transfer overwrite {}",
            if overwrite { "on" } else { "off" }
        ),
    );
    update_snapshot();
}

fn run_transfer() {
    let settings = transfer_settings();
    let Some(image) = settings.image.clone() else {
        set_output("status_message", "No transfer image selected");
        return;
    };
    if settings.sources.is_empty() {
        set_output("status_message", "No transfer tracks loaded");
        return;
    }
    let options = ImportListOptions {
        image: image.clone(),
        volume_name: settings.volume_name.clone(),
        project_name: settings.project_name.clone(),
        song_name: settings.song_name.clone(),
        sample_rate: settings.sample_rate,
        logical_tracks: settings.logical_tracks,
        copies: settings.copies,
        sources: settings.sources.clone(),
        source_channel: None,
        overwrite: settings.overwrite,
    };
    let controller = begin_transfer("Transfer to HD24");
    let progress = |value: &TransferProgress| report_transfer_progress(value);
    let warnings = RefCell::new(Vec::new());
    let accept = |warning: &ImportWarning| {
        warnings.borrow_mut().push(warning.clone());
        true
    };
    let result = import_track_list_with_progress_and_warnings(
        &options,
        Some(&progress),
        Some(&controller),
        Some(&accept),
    );
    end_transfer();
    match result {
        Ok(report) => match DriveCatalog::open(&image, selected_open_mode()) {
            Ok(catalog) => {
                update_widgets(&catalog);
                let warning_note = if warnings.borrow().is_empty() {
                    String::new()
                } else {
                    format!("; warnings: {}", warnings.borrow().len())
                };
                set_output(
                    "status_message",
                    &format!(
                        "Transfer complete: {} tracks, {} sectors{}",
                        report.imported_tracks, report.total_sectors, warning_note
                    ),
                );
            }
            Err(error) => set_output(
                "status_message",
                &format!("Transfer created image but cannot open it: {error}"),
            ),
        },
        Err(ImportError::Cancelled) => set_output("status_message", "Transfer cancelled"),
        Err(error) => set_output("status_message", &format!("Transfer failed: {error}")),
    }
    update_snapshot();
}

fn clear_transfer() {
    let controller = active_transfer_controller().clone();
    if let Some(controller) = controller {
        controller.cancel();
    }
    *active_transfer_controller() = None;
    *transfer_run_state() = TransferRunState::default();
    set_button_active("copy_transfer", true);
    set_button_active("to_hd24_transfer", true);
    set_transfer_cancel_visible(false);
    set_transfer_settings(TransferSettings::default());
    clear_to_hd24_files();
    set_output("status_message", "Cleared transfer details");
    update_snapshot();
}

fn move_to_hd24_files(delta: i32) {
    let mut rows: Vec<(String, i32)> = (1..=MAX_TRACKS)
        .map(|track| {
            let track = track as u32;
            let action = app::widget_from_id::<menu::Choice>(&to_hd24_action_id(track))
                .map_or(-1, |choice| choice.value());
            (to_hd24_file(track), action)
        })
        .collect();
    if rows.len() < 2 {
        return;
    }
    if delta < 0 {
        rows.rotate_left(1);
    }
    if delta > 0 {
        rows.rotate_right(1);
    }
    for (index, (file, action)) in rows.into_iter().enumerate() {
        let track = index as u32 + 1;
        set_output(&to_hd24_file_id(track), &file);
        if action >= 0 {
            set_to_hd24_action(track, action as u32);
        }
    }
}

fn to_hd24_entries() -> Vec<ToHd24Entry> {
    (1..=MAX_TRACKS)
        .filter_map(|track| {
            let track = track as u32;
            let source = to_hd24_file(track);
            let action = app::widget_from_id::<menu::Choice>(&to_hd24_action_id(track))
                .map_or(0, |choice| choice.value())
                .max(0) as u32;
            if source.is_empty() && action > 1 {
                return None;
            }
            Some(ToHd24Entry {
                track,
                source: PathBuf::from(source),
                action,
            })
        })
        .collect()
}

fn copy_to_hd24_ui() {
    let entries = to_hd24_entries();
    if entries.is_empty() {
        set_output(
            "status_message",
            "No files or track actions selected for Copy to HD24",
        );
        return;
    }
    let Some(catalog) = stored_catalog() else {
        set_output("status_message", "No drive selected for Copy to HD24");
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        set_output("status_message", "No drive selected for Copy to HD24");
        return;
    }
    let Some((catalog, project_index, song_index, _)) = selected_song("copy files to HD24") else {
        set_output("status_message", "No song selected for Copy to HD24");
        return;
    };
    if !require_write_mode() {
        return;
    }
    let mut imported = 0usize;
    let mut striped = 0usize;
    let mut erased = 0usize;
    let mut errors = Vec::new();
    let total = u64::try_from(entries.len()).unwrap_or(u64::MAX);
    let controller = begin_transfer("Copy to HD24");
    for (index, entry) in entries.into_iter().enumerate() {
        if controller.is_cancelled() {
            break;
        }
        let completed = u64::try_from(index).unwrap_or(0);
        report_transfer_progress(&TransferProgress {
            completed_bytes: completed,
            total_bytes: total,
        });
        match run_to_hd24_entry(
            &catalog.path,
            project_index + 1,
            song_index,
            entry,
            Some(&prompt_import_warning),
        ) {
            Ok(ToHd24Outcome::Imported) => imported += 1,
            Ok(ToHd24Outcome::Striped) => striped += 1,
            Ok(ToHd24Outcome::Erased) => erased += 1,
            Err(_) if controller.is_cancelled() => break,
            Err(error) => errors.push(error),
        }
    }
    end_transfer();
    if controller.is_cancelled() {
        set_output("status_message", "Transfer cancelled");
        update_snapshot();
        return;
    }
    if errors.is_empty() {
        set_output(
            "status_message",
            &copy_to_hd24_summary(imported, striped, erased),
        );
        update_snapshot();
        return;
    }
    set_output(
        "status_message",
        &format!(
            "{}, {} failed: {}",
            copy_to_hd24_summary(imported, striped, erased),
            errors.len(),
            errors.join("; ")
        ),
    );
    update_snapshot();
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GenerateKind {
    Smpte,
    Silence,
}

fn generate_confirmed(choice: Option<i32>) -> bool {
    choice == Some(0)
}

fn ask_generate_confirmation() -> bool {
    generate_confirmed(dialog::choice2_default(
        GENERATE_OVERWRITE_PROMPT,
        "Yes",
        "No",
        "",
    ))
}

fn smpte_offset_frame(offset_wamples: u32, sample_rate: u32) -> u64 {
    if sample_rate == 0 {
        return 0;
    }
    u64::from(offset_wamples) * u64::from(FrameRate::Fps30.per_second()) / u64::from(sample_rate)
}

fn smpte_start_timecode(offset_wamples: u32, sample_rate: u32) -> Timecode {
    Timecode::from_frame_number(
        smpte_offset_frame(offset_wamples, sample_rate),
        FrameRate::Fps30,
    )
}

fn selected_track_indices() -> Vec<u32> {
    let state = recorder::state();
    (0..state.logical_channels.min(state.track_selected.len()))
        .filter(|&track| state.is_track_selected(track))
        .map(|track| track as u32)
        .collect()
}

fn recorder_tab_is_active() -> bool {
    app::widget_from_id::<group::Tabs>("main_tabs")
        .and_then(|tabs| tabs.value())
        .is_some_and(|widget| widget.label() == "Recorder" && widget.visible())
}

fn show_action_error(message: &str) {
    set_output("status_message", message);
    if !recorder_tab_is_active() && !cfg!(test) {
        dialog::alert_default(message);
    }
}

fn parse_f32_input(value: &str, default: f32) -> f32 {
    value
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(default)
}

fn parse_u32_input(value: &str, default: u32) -> u32 {
    value
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClickDialogResult {
    start_bpm: f32,
    end_bpm: f32,
    beats_per_bar: u32,
    beat_unit: u32,
    subdivision: u32,
}

pub fn click_dialog_result(
    start_bpm: &str,
    end_bpm: &str,
    tsig: &str,
    subdivision: &str,
) -> ClickDialogResult {
    let (beats_per_bar, beat_unit) = parse_time_signature(tsig);
    ClickDialogResult {
        start_bpm: parse_f32_input(start_bpm, 120.0),
        end_bpm: parse_f32_input(end_bpm, 120.0),
        beats_per_bar,
        beat_unit,
        subdivision: parse_u32_input(subdivision, 1),
    }
}

pub fn parse_time_signature(value: &str) -> (u32, u32) {
    let mut parts = value.trim().split('/');
    let beats = parts
        .next()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(4);
    let unit = parts
        .next()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|v| matches!(*v, 1 | 2 | 4 | 8 | 16 | 32))
        .unwrap_or(4);
    (beats, unit)
}

pub fn tap_bpm_from_intervals_ms(intervals_ms: &[u64]) -> Option<f32> {
    if intervals_ms.is_empty() {
        return None;
    }
    let sum: u64 = intervals_ms.iter().sum();
    let avg = sum as f32 / intervals_ms.len() as f32;
    if avg <= 0.0 {
        return None;
    }
    Some((60_000.0 / avg).clamp(20.0, 400.0))
}

fn prompt_click_params() -> Option<ClickDialogResult> {
    if cfg!(test) {
        return Some(ClickDialogResult {
            start_bpm: 120.0,
            end_bpm: 120.0,
            beats_per_bar: 4,
            beat_unit: 4,
            subdivision: 1,
        });
    }
    let mut win = window::Window::default()
        .with_size(320, 220)
        .with_label("Generate Click Track");
    let mut start = input::FloatInput::default()
        .with_pos(130, 20)
        .with_size(80, 24);
    start.set_value("120");
    let mut start_lbl = frame::Frame::default()
        .with_pos(20, 20)
        .with_size(100, 24)
        .with_label("Start BPM:");
    start_lbl.set_align(enums::Align::Inside | enums::Align::Left);
    let mut end = input::FloatInput::default()
        .with_pos(130, 50)
        .with_size(80, 24);
    end.set_value("120");
    let mut end_lbl = frame::Frame::default()
        .with_pos(20, 50)
        .with_size(100, 24)
        .with_label("End BPM:");
    end_lbl.set_align(enums::Align::Inside | enums::Align::Left);
    let mut tsig = input::Input::default().with_pos(130, 80).with_size(80, 24);
    tsig.set_value("4/4");
    let mut tsig_lbl = frame::Frame::default()
        .with_pos(20, 80)
        .with_size(100, 24)
        .with_label("Time sig:");
    tsig_lbl.set_align(enums::Align::Inside | enums::Align::Left);
    let mut subdiv = input::IntInput::default()
        .with_pos(130, 110)
        .with_size(80, 24);
    subdiv.set_value("1");
    let mut subdiv_lbl = frame::Frame::default()
        .with_pos(20, 110)
        .with_size(100, 24)
        .with_label("Subdivision:");
    subdiv_lbl.set_align(enums::Align::Inside | enums::Align::Left);
    let mut tap = button::Button::default()
        .with_pos(220, 20)
        .with_size(70, 24)
        .with_label("Tap");
    let mut ok = button::Button::default()
        .with_pos(130, 160)
        .with_size(70, 28)
        .with_label("OK");
    let mut cancel = button::Button::default()
        .with_pos(220, 160)
        .with_size(70, 28)
        .with_label("Cancel");
    win.end();
    win.make_modal(true);

    let taps: std::rc::Rc<std::cell::RefCell<Vec<std::time::Instant>>> =
        std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let taps_cb = taps.clone();
    let mut start_tap = start.clone();
    tap.set_callback(move |_| {
        let now = std::time::Instant::now();
        let mut v = taps_cb.borrow_mut();
        if let Some(last) = v.last()
            && now.duration_since(*last).as_secs() > 2
        {
            v.clear();
        }
        v.push(now);
        if v.len() > 6 {
            let drain = v.len() - 6;
            v.drain(0..drain);
        }
        if v.len() >= 2 {
            let intervals: Vec<u64> = v
                .windows(2)
                .map(|w| w[1].duration_since(w[0]).as_millis() as u64)
                .collect();
            if let Some(bpm) = tap_bpm_from_intervals_ms(&intervals) {
                start_tap.set_value(&format!("{:.1}", bpm));
            }
        }
    });
    let confirmed = std::rc::Rc::new(std::cell::Cell::new(false));
    let confirmed_ok = confirmed.clone();
    let mut win_ok = win.clone();
    ok.set_callback(move |_| {
        confirmed_ok.set(true);
        win_ok.hide();
    });
    let mut win_cancel = win.clone();
    cancel.set_callback(move |_| {
        win_cancel.hide();
    });
    win.show();
    while win.shown() {
        app::wait();
    }
    if !confirmed.get() {
        return None;
    }
    Some(click_dialog_result(
        &start.value(),
        &end.value(),
        &tsig.value(),
        &subdiv.value(),
    ))
}

fn generate_click_ui() {
    let tracks = selected_track_indices();
    if tracks.is_empty() {
        fluid_setup::lcd_show_no_track_selected();
        show_action_error("No tracks selected for Click");
        return;
    }
    let Some((catalog, project_index, song_index, song)) = selected_song("generate click track")
    else {
        return;
    };
    if !require_write_mode() {
        return;
    }
    if recording_is_active() {
        show_action_error("Stop recording before generating click");
        return;
    }
    if playback_is_playing() {
        show_action_error("Stop playback before generating click");
        return;
    }
    let Some(params) = prompt_click_params() else {
        set_output("status_message", "Click generation cancelled");
        return;
    };
    let click_params = hd24_rust::click::ClickParams {
        start_bpm: params.start_bpm,
        end_bpm: params.end_bpm,
        beats_per_bar: params.beats_per_bar,
        beat_unit: params.beat_unit,
        subdivision: params.subdivision,
    };
    if let Err(error) = hd24_rust::click::validate_params(&click_params) {
        show_action_error(&format!("Invalid click settings: {error}"));
        return;
    }
    if let Err(error) = ensure_undo_stack(&catalog.path) {
        show_action_error(&format!("Cannot prepare undo for click: {error}"));
        return;
    }
    if let Err(error) = push_edit_undo_layer(&catalog.path, "Generate click") {
        show_action_error(&format!("Cannot prepare undo for click: {error}"));
        return;
    }
    let mut completed = 0usize;
    let mut errors = Vec::new();
    let mut sync_error = None;
    {
        let mut state = undo_state();
        let Some(entry) = state.as_mut() else {
            show_action_error("Cannot prepare undo for click");
            return;
        };
        let result = hd24_rust::click::generate_click_track_on_source(
            &mut entry.stack,
            project_index + 1,
            song_index,
            &tracks,
            &click_params,
        );
        match result {
            Ok(n) => completed = n,
            Err(error) => errors.push(error.to_string()),
        }
        if let Err(error) = entry.stack.sync() {
            sync_error = Some(error.to_string());
        }
    }
    if let Some(error) = sync_error {
        show_action_error(&format!("Cannot save undo state: {error}"));
        return;
    }
    if errors.is_empty() {
        set_output(
            "status_message",
            &format!(
                "Generated click on {completed} selected track(s) ({}-{} BPM {}/{})",
                click_params.start_bpm,
                click_params.end_bpm,
                click_params.beats_per_bar,
                click_params.beat_unit
            ),
        );
    } else {
        let message = format!("Generate click failed: {}", errors.join("; "));
        show_action_error(&message);
    }
    let _ = song; // keep context
    refresh_edit_menu();
    update_snapshot();
}

fn generate_ui(kind: GenerateKind) {
    let tracks = selected_track_indices();
    if tracks.is_empty() {
        fluid_setup::lcd_show_no_track_selected();
        show_action_error("No tracks selected for Generate");
        return;
    }
    let Some((catalog, project_index, song_index, song)) = selected_song("generate a signal")
    else {
        return;
    };
    if !require_write_mode() {
        return;
    }
    if !ask_generate_confirmation() {
        set_output("status_message", "Generate cancelled");
        return;
    }
    let offset_wamples = song
        .locate_point_wamples
        .get(LOCATE_SONG_START)
        .copied()
        .unwrap_or(0);
    let start = smpte_start_timecode(offset_wamples, song.sample_rate);
    let undo_label = generate_undo_label(kind);
    if let Err(error) = ensure_undo_stack(&catalog.path) {
        show_action_error(&format!("Cannot prepare undo for Generate: {error}"));
        return;
    }
    if let Err(error) = push_edit_undo_layer(&catalog.path, undo_label) {
        show_action_error(&format!("Cannot prepare undo for Generate: {error}"));
        return;
    }
    let mut completed = 0usize;
    let mut errors = Vec::new();
    let mut sync_error = None;
    {
        let mut state = undo_state();
        let Some(entry) = state.as_mut() else {
            show_action_error("Cannot prepare undo for Generate");
            return;
        };
        let mut fst = WordSwapSource::new(&mut entry.stack);
        for track in tracks {
            let result = match kind {
                GenerateKind::Smpte => stripe_smpte_track_with_timecode_on_source(
                    &mut fst,
                    project_index + 1,
                    song_index,
                    track,
                    start,
                ),
                GenerateKind::Silence => {
                    erase_track_on_source(&mut fst, project_index + 1, song_index, track)
                }
            };
            match result {
                Ok(()) => completed += 1,
                Err(error) => errors.push(format!("track {}: {error}", track + 1)),
            }
        }
        if let Err(error) = fst.sync() {
            sync_error = Some(error.to_string());
        }
    }
    if let Some(error) = sync_error {
        show_action_error(&format!("Cannot save undo state: {error}"));
        return;
    }
    let label = match kind {
        GenerateKind::Smpte => "SMPTE",
        GenerateKind::Silence => "Silence",
    };
    if errors.is_empty() {
        set_output(
            "status_message",
            &format!("Generated {label} on {completed} selected track(s)"),
        );
    } else {
        let message = format!(
            "Generated {label} on {completed} selected track(s), {} failed: {}",
            errors.len(),
            errors.join("; ")
        );
        show_action_error(&message);
    }
    refresh_edit_menu();
    update_snapshot();
}

fn generate_undo_label(kind: GenerateKind) -> &'static str {
    match kind {
        GenerateKind::Smpte => "Generate SMPTE",
        GenerateKind::Silence => "Generate silence",
    }
}

#[cfg(test)]
fn generate_tracks_with_undo(
    path: &Path,
    kind: GenerateKind,
    project_index: usize,
    song_index: usize,
    tracks: &[u32],
    start: Timecode,
) -> Result<(usize, Vec<String>), String> {
    if project_index == 0 {
        return Err("project index starts at 1".to_owned());
    }
    let project = project_index;
    let song = song_index.saturating_add(1);
    let undo_label = generate_undo_label(kind);
    ensure_undo_stack(path)?;
    push_edit_undo_layer(path, undo_label)?;
    let mut completed = 0usize;
    let mut errors = Vec::new();
    {
        let mut state = undo_state();
        let Some(entry) = state.as_mut() else {
            return Err("Cannot prepare undo".to_owned());
        };
        let mut fst = WordSwapSource::new(&mut entry.stack);
        for &track in tracks {
            let result = match kind {
                GenerateKind::Smpte => stripe_smpte_track_with_timecode_on_source(
                    &mut fst, project, song, track, start,
                ),
                GenerateKind::Silence => erase_track_on_source(&mut fst, project, song, track),
            };
            match result {
                Ok(()) => completed += 1,
                Err(error) => errors.push(format!("track {}: {error}", track + 1)),
            }
        }
        fst.sync().map_err(|error| error.to_string())?;
    }
    Ok((completed, errors))
}

fn copy_edit_range_ui() {
    let tracks = selected_track_indices();
    if tracks.is_empty() {
        fluid_setup::lcd_show_no_track_selected();
        show_action_error("No tracks selected for Copy");
        return;
    }
    let Some(request) = clipboard_request(&tracks, "copy regions") else {
        return;
    };
    fluid_setup::lcd_show_progress("Copy Region(s)", 0);
    let progress = |value: &TransferProgress| {
        let percent = u8::try_from(value.percent().min(100)).unwrap_or(100);
        fluid_setup::lcd_show_progress("Copy Region(s)", percent);
        app::check();
    };
    let result = clipboard::copy_region_to_clipboard(&request, Some(&progress));
    fluid_setup::lcd_restore_song_info();
    match result {
        Ok(entry) => {
            set_output(
                "status_message",
                &format!("Copied {} track(s) to clipboard", entry.channels),
            );
            set_clipboard(entry);
        }
        Err(error) => show_copy_error(error),
    }
    refresh_edit_menu();
    update_snapshot();
}

fn copy_mix_edit_range_ui() {
    let tracks = selected_track_indices();
    if tracks.is_empty() {
        fluid_setup::lcd_show_no_track_selected();
        show_action_error("No tracks selected for Copy Mix");
        return;
    }
    let Some(request) = clipboard_request(&tracks, "copy mix") else {
        return;
    };
    let mixer = mixer::state();
    fluid_setup::lcd_show_progress("Copy Mix", 0);
    let progress = |value: &TransferProgress| {
        let percent = u8::try_from(value.percent().min(100)).unwrap_or(100);
        fluid_setup::lcd_show_progress("Copy Mix", percent);
        app::check();
    };
    let result = clipboard::copy_mix_to_clipboard(&request, &mixer, Some(&progress));
    fluid_setup::lcd_restore_song_info();
    match result {
        Ok(entry) => {
            set_output("status_message", "Copied stereo mix to clipboard");
            set_clipboard(entry);
        }
        Err(error) => show_copy_error(error),
    }
    refresh_edit_menu();
    update_snapshot();
}

fn clipboard_request(tracks: &[u32], purpose: &str) -> Option<CopyRequest> {
    let (catalog, project_index, song_index, song) = selected_song(purpose)?;
    let Some(edit_in) = song.locate_point_wamples.get(LOCATE_EDIT_IN).copied() else {
        show_action_error("No edit range set");
        return None;
    };
    let Some(edit_out) = song.locate_point_wamples.get(LOCATE_EDIT_OUT).copied() else {
        show_action_error("No edit range set");
        return None;
    };
    if edit_in == 0 && edit_out == 0 {
        show_action_error("No edit range set");
        return None;
    }
    Some(CopyRequest {
        image: catalog.path.clone(),
        project: project_index + 1,
        song: song_index,
        tracks: selected_track_flags(tracks),
        start_wample: edit_in,
        end_wample: edit_out,
        song_wamples: song.locate_point_wamples.last().copied().unwrap_or(0),
        sample_rate: song.sample_rate,
        output_dir: clipboard::clipboard_dir(),
    })
}

fn show_copy_error(error: ClipboardError) {
    match error {
        ClipboardError::TooLong => show_action_error("Copy of data is too long"),
        ClipboardError::InvalidRange(reason) => {
            show_action_error(&format!("Invalid edit range: {reason}"));
        }
        other => show_action_error(&format!("Copy failed: {other}")),
    }
}

fn selected_track_flags(tracks: &[u32]) -> Vec<bool> {
    let mut flags = vec![false; MAX_TRACKS];
    for &track in tracks {
        if let Some(flag) = flags.get_mut(track as usize) {
            *flag = true;
        }
    }
    flags
}

fn replace_audio_ui() {
    let tracks = selected_track_indices();
    if tracks.is_empty() {
        fluid_setup::lcd_show_no_track_selected();
        show_action_error("No tracks selected for Replace");
        return;
    }
    let Some((catalog, project_index, song_index, song)) = selected_song("replace audio") else {
        return;
    };
    if !require_write_mode() {
        return;
    }
    if recording_is_active() {
        show_action_error("Stop recording before replacing audio");
        return;
    }
    if playback_is_playing() {
        show_action_error("Stop playback before replacing audio");
        return;
    }

    let clipboard = clipboard_state().clone();
    let Some(clipboard) = clipboard else {
        show_action_error("No clipboard");
        return;
    };
    let channels = usize::from(clipboard.channels);
    if channels == 0 || !tracks.len().is_multiple_of(channels) {
        show_action_error("Selected track count is not a multiple of clipboard channel count");
        return;
    }
    let input = match read_pcm_input_file(&clipboard.path) {
        Ok(input) => input,
        Err(error) => {
            show_action_error(&format!("Clipboard is invalid: {error}"));
            return;
        }
    };
    if input.sample_rate != song.sample_rate {
        show_action_error("Clipboard sample rate does not match song");
        return;
    }
    if let Err(error) = ensure_undo_stack(&catalog.path) {
        show_action_error(&format!("Cannot prepare undo for replace: {error}"));
        return;
    }
    if let Err(error) = push_edit_undo_layer(&catalog.path, "Replace audio") {
        show_action_error(&format!("Cannot prepare undo for replace: {error}"));
        return;
    }

    let request = ReplaceRequest {
        project: project_index + 1,
        song: song_index,
        tracks: tracks.clone(),
        start_wample: recorder::position_wample(),
        clipboard: clipboard.path.clone(),
        clipboard_channels: clipboard.channels,
        crossfade: true,
    };
    fluid_setup::lcd_show_progress("  Track Paste   ", 0);
    let progress = |value: &TransferProgress| {
        let percent = u8::try_from(value.percent().min(100)).unwrap_or(100);
        fluid_setup::lcd_show_progress("  Track Paste   ", percent);
        app::check();
    };
    let result: Result<usize, ReplaceError>;
    let mut sync_error = None;
    {
        let mut state = undo_state();
        let Some(entry) = state.as_mut() else {
            fluid_setup::lcd_restore_song_info();
            show_action_error("Cannot prepare undo for replace");
            return;
        };
        result =
            replace_clipboard_on_source_with_progress(&mut entry.stack, &request, Some(&progress));
        if let Err(error) = entry.stack.sync() {
            sync_error = Some(error.to_string());
        }
    }
    fluid_setup::lcd_restore_song_info();
    if let Some(error) = sync_error {
        show_action_error(&format!("Cannot save undo state: {error}"));
        return;
    }
    match result {
        Ok(count) => set_output(
            "status_message",
            &format!("Replaced audio on {count} selected track(s)"),
        ),
        Err(ReplaceError::ReadOnly) => show_action_error("Drive is read only"),
        Err(ReplaceError::WriteProtected) => show_action_error("Song is write protected"),
        Err(ReplaceError::NoClipboard) => show_action_error("No clipboard"),
        Err(ReplaceError::InvalidClipboard(_)) => show_action_error("Clipboard is invalid"),
        Err(ReplaceError::RateMismatch { .. }) => {
            show_action_error("Clipboard sample rate does not match song");
        }
        Err(ReplaceError::ChannelMismatch { .. }) => {
            show_action_error("Selected track count is not a multiple of clipboard channel count");
        }
        Err(error) => show_action_error(&format!("Replace failed: {error}")),
    }
    refresh_edit_menu();
    update_snapshot();
}

fn reverse_edit_range_ui() {
    let tracks = selected_track_indices();
    if tracks.is_empty() {
        fluid_setup::lcd_show_no_track_selected();
        show_action_error("No tracks selected for Reverse");
        return;
    }
    let Some((catalog, project_index, song_index, _)) = selected_song("reverse audio") else {
        return;
    };
    if !require_write_mode() {
        return;
    }
    if recording_is_active() {
        show_action_error("Stop recording before reversing audio");
        return;
    }
    if playback_is_playing() {
        show_action_error("Stop playback before reversing audio");
        return;
    }
    if let Err(error) = ensure_undo_stack(&catalog.path) {
        show_action_error(&format!("Cannot prepare undo for reverse: {error}"));
        return;
    }
    if let Err(error) = push_edit_undo_layer(&catalog.path, "Reverse audio") {
        show_action_error(&format!("Cannot prepare undo for reverse: {error}"));
        return;
    }

    let mut completed = 0usize;
    let mut errors = Vec::new();
    let mut sync_error = None;
    {
        let mut state = undo_state();
        let Some(entry) = state.as_mut() else {
            show_action_error("Cannot prepare undo for reverse");
            return;
        };
        for track in tracks {
            let result = reverse_edit_range_on_source(
                &mut entry.stack,
                project_index + 1,
                song_index,
                &[track],
            );
            match result {
                Ok(_) => completed += 1,
                Err(error) => errors.push(format!("track {}: {error}", track + 1)),
            }
        }
        if let Err(error) = entry.stack.sync() {
            sync_error = Some(error.to_string());
        }
    }
    if let Some(error) = sync_error {
        show_action_error(&format!("Cannot save undo state: {error}"));
        return;
    }
    if errors.is_empty() {
        set_output(
            "status_message",
            &format!("Reversed audio on {completed} selected track(s)"),
        );
    } else {
        let message = format!(
            "Reversed audio on {completed} selected track(s), {} failed: {}",
            errors.len(),
            errors.join("; ")
        );
        show_action_error(&message);
    }
    refresh_edit_menu();
    update_snapshot();
}

fn fade_edit_range_ui(kind: FadeKind) {
    let action_name = match kind {
        FadeKind::In => "fade in",
        FadeKind::Out => "fade out",
    };
    let label = kind.label();
    let tracks = selected_track_indices();
    if tracks.is_empty() {
        fluid_setup::lcd_show_no_track_selected();
        show_action_error(&format!("No tracks selected for {label}"));
        return;
    }
    let Some((catalog, project_index, song_index, _)) = selected_song(action_name) else {
        return;
    };
    if !require_write_mode() {
        return;
    }
    if recording_is_active() {
        show_action_error(&format!("Stop recording before applying {action_name}"));
        return;
    }
    if playback_is_playing() {
        show_action_error(&format!("Stop playback before applying {action_name}"));
        return;
    }
    if let Err(error) = ensure_undo_stack(&catalog.path) {
        show_action_error(&format!("Cannot prepare undo for {action_name}: {error}"));
        return;
    }
    if let Err(error) = push_edit_undo_layer(&catalog.path, label) {
        show_action_error(&format!("Cannot prepare undo for {action_name}: {error}"));
        return;
    }

    let mut completed = 0usize;
    let mut errors = Vec::new();
    let mut sync_error = None;
    {
        let mut state = undo_state();
        let Some(entry) = state.as_mut() else {
            show_action_error(&format!("Cannot prepare undo for {action_name}"));
            return;
        };
        for track in tracks {
            let result = fade_edit_range_on_source(
                &mut entry.stack,
                project_index + 1,
                song_index,
                &[track],
                kind,
            );
            match result {
                Ok(_) => completed += 1,
                Err(error) => errors.push(format!("track {}: {error}", track + 1)),
            }
        }
        if let Err(error) = entry.stack.sync() {
            sync_error = Some(error.to_string());
        }
    }
    if let Some(error) = sync_error {
        show_action_error(&format!("Cannot save undo state: {error}"));
        return;
    }
    if errors.is_empty() {
        set_output(
            "status_message",
            &format!("{label} applied on {completed} selected track(s)"),
        );
    } else {
        let message = format!(
            "{label} applied on {completed} selected track(s), {} failed: {}",
            errors.len(),
            errors.join("; ")
        );
        show_action_error(&message);
    }
    refresh_edit_menu();
    update_snapshot();
}

fn prompt_import_warning(warning: &ImportWarning) -> bool {
    let proceed = confirm_import_warning(dialog::choice2_default(
        &warning.dialog_text(),
        "&OK",
        "&Cancel",
        "",
    ));
    if !proceed {
        request_transfer_cancel();
    }
    proceed
}

fn confirm_import_warning(choice: Option<i32>) -> bool {
    choice == Some(0)
}

fn run_to_hd24_entry(
    image: &Path,
    project_index: usize,
    song_index: usize,
    entry: ToHd24Entry,
    warning: Option<&dyn Fn(&ImportWarning) -> bool>,
) -> Result<ToHd24Outcome, String> {
    if entry.action == 0 {
        return erase_track(image, project_index, song_index, entry.track - 1)
            .map(|()| ToHd24Outcome::Erased)
            .map_err(|error| format!("track {}: {error}", entry.track));
    }
    if entry.action == 1 {
        return stripe_smpte_track(image, project_index, song_index, entry.track - 1)
            .map(|()| ToHd24Outcome::Striped)
            .map_err(|error| format!("track {}: {error}", entry.track));
    }
    let source_channel = (entry.action > 2).then(|| (entry.action - 2) as u16);
    import_wav_to_track_with_warnings(
        image,
        ImportWavOptions {
            project_index,
            song_index,
            track: entry.track - 1,
            source: entry.source,
            source_channel,
            allow_overwrite: true,
        },
        warning,
    )
    .map(|_| ToHd24Outcome::Imported)
    .map_err(|error| format!("track {}: {error}", entry.track))
}

fn render_preview(directory: &Path) {
    let Some(catalog) = stored_catalog() else {
        set_output("status_message", "No drive selected");
        return;
    };
    let song_value = choice_value("song_name");
    if song_value <= 0 {
        set_output("status_message", "No song selected");
        return;
    }
    let project = choice_value("project_name").max(0) as usize + 1;
    let sample_rate = catalog
        .projects
        .get(project - 1)
        .and_then(|item| item.songs.get((song_value - 1) as usize))
        .map_or(48_000, |song| song.sample_rate);
    let start = recorder::position_wample();
    let window = wamples_from_seconds(sample_rate, 5).unwrap_or(sample_rate);
    let end = start.saturating_add(window).min(recorder::song_wamples());
    if end <= start {
        set_output("status_message", "No audio available for preview");
        return;
    }
    let options = CopyOptions {
        project,
        song: Some(song_value as usize),
        tracks: vec![false; MAX_TRACKS],
        output_dir: directory.to_path_buf(),
        format: CopyFormat::Wav32,
        start_wample: Some(start),
        end_wample: Some(end),
        autosplit: false,
        mix_left: true,
        filename_format: "<pn>-<sn>-preview".to_owned(),
        mixer: Some(mixer::state()),
        ..CopyOptions::default()
    };
    copy_to_pc_run(&catalog.path, &options, true);
}

fn choose_copy_directory() {
    let mut chooser = dialog::NativeFileChooser::new(dialog::NativeFileChooserType::BrowseDir);
    if let Some(dir) = settings::last_dir("copy_dir") {
        let _ = chooser.set_directory(&dir);
    }
    match chooser.try_show() {
        Ok(dialog::NativeFileChooserAction::Success) => {}
        Ok(_) => return,
        Err(error) => {
            set_output(
                "status_message",
                &format!("Cannot open file chooser: {error}"),
            );
            return;
        }
    }
    let directory = chooser.filename();
    if directory.as_os_str().is_empty() || !directory.is_dir() {
        return;
    }
    settings::remember_dir("copy_dir", &directory);
    set_input("copy_project_dir", &directory.to_string_lossy());
}

fn disabled_button(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    label: &str,
    id: &str,
    tooltip: &str,
) -> button::Button {
    let mut widget = button::Button::default()
        .with_pos(x, y)
        .with_size(width, height)
        .with_label(label);
    widget.set_id(id);
    widget.set_label_size(12);
    widget.deactivate();
    widget.set_tooltip(tooltip);
    widget
}

fn add_status_bar() {
    let mut statusbar = group::Group::default().with_pos(0, 510).with_size(605, 20);
    statusbar.set_frame(enums::FrameType::DownBox);
    statusbar.set_color(enums::Color::Light2);
    statusbar.begin();
    let mut status = output::Output::default()
        .with_pos(0, 510)
        .with_size(605, 20);
    status.set_id("status_message");
    status.set_color(enums::Color::Light2);
    status.set_label_size(12);
    status.set_text_size(12);
    statusbar.end();
}

fn add_menu_item(menu: &mut menu::MenuBar, label: &str, flag: menu::MenuFlag) {
    add_menu_item_with_shortcut(menu, label, enums::Shortcut::None, flag);
}

fn add_menu_item_with_shortcut(
    menu: &mut menu::MenuBar,
    label: &str,
    shortcut: enums::Shortcut,
    flag: menu::MenuFlag,
) {
    menu.add(label, shortcut, flag, menu_callback);
}

#[cfg(test)]
fn edit_menu_state_for_test(
    undo: Option<&str>,
    redo: Option<&str>,
) -> (String, bool, String, bool) {
    let undo_label = menu_path_undo(undo);
    let redo_label = menu_path_redo(redo);
    (undo_label, undo.is_some(), redo_label, redo.is_some())
}

#[cfg(test)]
fn edit_menu_item_labels_for_test(undo: Option<&str>, redo: Option<&str>) -> (String, String) {
    (menu_item_label_undo(undo), menu_item_label_redo(redo))
}

#[cfg(test)]
fn edit_menu_paths_for_test(undo: Option<&str>, redo: Option<&str>) -> (String, String) {
    (menu_path_undo(undo), menu_path_redo(redo))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MenuAction {
    DetectDrives,
    OpenImage,
    SaveImage,
    SaveChanges,
    RevertChanges,
    ExportCatalog,
    PrintCatalog,
    SaveMixerFile,
    LoadMixerFile,
    SaveMixerDrive,
    LoadMixerDrive,
    SelectDevice,
    LoadHeader,
    CreateHeader,
    RecoverPowerFailure,
    Wavefix,
    Exit,
    Undo,
    Redo,
    SetEditStart,
    SetEditEnd,
    CopyEditRange,
    CopyMixEditRange,
    ReplaceClipboard,
    ReverseEditRange,
    FadeInEditRange,
    FadeOutEditRange,
    SortSongs,
    GenerateSmpte,
    GenerateSilence,
    GenerateClick,
    Options,
    Format,
    About,
    SystemInfo,
    ReportIssue,
    Credits,
}

fn menu_action(path: &str) -> Option<MenuAction> {
    let action = match path {
        "&File/&Detect HD24 drives" => MenuAction::DetectDrives,
        "&File/&Open drive image..." => MenuAction::OpenImage,
        "&File/&Save drive image..." => MenuAction::SaveImage,
        "&File/Save &changes" => MenuAction::SaveChanges,
        "&File/&Revert changes" => MenuAction::RevertChanges,
        "&File/&Catalog/&Export catalog..." => MenuAction::ExportCatalog,
        "&File/&Catalog/&Print catalog" => MenuAction::PrintCatalog,
        "&File/&Mixer/&Save mixer settings to file,,," => MenuAction::SaveMixerFile,
        "&File/&Mixer/&Load mixer settings from file..." => MenuAction::LoadMixerFile,
        "&File/&Mixer/&Save mixer settings to HD24 drive,,," => MenuAction::SaveMixerDrive,
        "&File/&Mixer/&Load mixer settings from HD24 drive..." => MenuAction::LoadMixerDrive,
        "&File/&Recovery/&Select device..." => MenuAction::SelectDevice,
        "&File/&Recovery/Load &header file..." => MenuAction::LoadHeader,
        "&File/&Recovery/&Create header file..." => MenuAction::CreateHeader,
        "&File/&Recovery/Recover song from &power failure" => MenuAction::RecoverPowerFailure,
        "&File/&Recovery/&Wavefix..." => MenuAction::Wavefix,
        "&File/E&xit" => MenuAction::Exit,
        p if p == menu_path_undo(None) || p.starts_with("&Edit/&Undo ") => MenuAction::Undo,
        p if p == menu_path_redo(None) || p.starts_with("&Edit/&Redo ") => MenuAction::Redo,
        "&Edit/Set Edit &Start" => MenuAction::SetEditStart,
        "&Edit/Set Edit &End" => MenuAction::SetEditEnd,
        "&Edit/&Copy" => MenuAction::CopyEditRange,
        "&Edit/&Copy Mix" => MenuAction::CopyMixEditRange,
        "&Edit/&Replace" => MenuAction::ReplaceClipboard,
        "&Effects/&Reverse audio" => MenuAction::ReverseEditRange,
        "&Effects/&Fade in" => MenuAction::FadeInEditRange,
        "&Effects/Fade &out" => MenuAction::FadeOutEditRange,
        "&Tools/Alter &order of songs in project/Sort &Alphabetically" => MenuAction::SortSongs,
        "&Effects/&Generate/SMPTE" => MenuAction::GenerateSmpte,
        "&Effects/&Generate/Silence" => MenuAction::GenerateSilence,
        "&Effects/&Generate/Click track..." => MenuAction::GenerateClick,
        "&Tools/&Options..." => MenuAction::Options,
        "&Tools/Format..." => MenuAction::Format,
        "&Help/&About" => MenuAction::About,
        "&Help/System &Info" => MenuAction::SystemInfo,
        "&Help/Report a &bug or request a feature" => MenuAction::ReportIssue,
        "&Help/&Credits" => MenuAction::Credits,
        _ => return None,
    };
    Some(action)
}

fn undo_item_text(name: Option<&str>) -> String {
    match name {
        Some(name) if !name.is_empty() => format!("&Undo {name}"),
        _ => "&Undo".to_owned(),
    }
}

fn redo_item_text(name: Option<&str>) -> String {
    match name {
        Some(name) if !name.is_empty() => format!("&Redo {name}"),
        _ => "&Redo".to_owned(),
    }
}

fn menu_item_label_undo(name: Option<&str>) -> String {
    undo_item_text(name)
}

fn menu_item_label_redo(name: Option<&str>) -> String {
    redo_item_text(name)
}

fn menu_path_undo(name: Option<&str>) -> String {
    format!("&Edit/{}", undo_item_text(name))
}

fn menu_path_redo(name: Option<&str>) -> String {
    format!("&Edit/{}", redo_item_text(name))
}

fn set_menu_item_enabled(item: &mut menu::MenuItem, enabled: bool) {
    if enabled {
        item.activate();
    } else {
        item.deactivate();
    }
}

fn find_edit_menu_item(menu: &menu::MenuBar, prefix: &str) -> Option<menu::MenuItem> {
    for index in 0..menu.size() {
        let Some(label) = menu.text(index) else {
            continue;
        };
        if label == prefix || label.starts_with(&format!("{prefix} ")) {
            return menu.at(index);
        }
    }
    None
}

fn find_file_menu_item(menu: &menu::MenuBar, label: &str) -> Option<menu::MenuItem> {
    for index in 0..menu.size() {
        let Some(text) = menu.text(index) else {
            continue;
        };
        if text == label {
            return menu.at(index);
        }
    }
    None
}

fn undo_redo_blocked() -> bool {
    recording_is_active() || playback_is_active()
}

fn replace_available(clipboard: Option<&Clipboard>, selected_tracks: usize) -> bool {
    let Some(clipboard) = clipboard else {
        return false;
    };
    let channels = usize::from(clipboard.channels);
    channels > 0 && selected_tracks > 0 && selected_tracks.is_multiple_of(channels)
}

fn refresh_edit_menu_bar(menu: &menu::MenuBar) {
    let blocked = undo_redo_blocked();
    let undo = if blocked { None } else { undo_label() };
    let redo = if blocked { None } else { redo_label() };
    let undo_item_label = menu_item_label_undo(undo.as_deref());
    let redo_item_label = menu_item_label_redo(redo.as_deref());
    if let Some(mut item) = find_edit_menu_item(menu, "&Undo") {
        item.set_label(&undo_item_label);
        set_menu_item_enabled(&mut item, undo.is_some());
    }
    if let Some(mut item) = find_edit_menu_item(menu, "&Redo") {
        item.set_label(&redo_item_label);
        set_menu_item_enabled(&mut item, redo.is_some());
    }
    let clipboard = clipboard_state();
    let replace = replace_available(clipboard.as_ref(), selected_track_indices().len());
    drop(clipboard);
    if let Some(mut item) = find_edit_menu_item(menu, "&Replace") {
        set_menu_item_enabled(&mut item, replace);
    }
    let pending = active_catalog_path().is_some_and(|path| has_pending_undo_changes(&path));
    if let Some(mut item) = find_file_menu_item(menu, "Save &changes") {
        set_menu_item_enabled(&mut item, pending);
    }
    if let Some(mut item) = find_file_menu_item(menu, "&Revert changes") {
        set_menu_item_enabled(&mut item, pending);
    }
}

fn refresh_edit_menu() {
    let Some(menu) = app::widget_from_id::<menu::MenuBar>("main_menu_bar") else {
        return;
    };
    refresh_edit_menu_bar(&menu);
}

fn undo_label() -> Option<String> {
    undo_state()
        .as_ref()
        .and_then(|entry| entry.stack.undo_label().map(str::to_owned))
}

fn redo_label() -> Option<String> {
    undo_state()
        .as_ref()
        .and_then(|entry| entry.stack.redo_label().map(str::to_owned))
}

fn active_catalog_path() -> Option<PathBuf> {
    stored_catalog()
        .map(|catalog| catalog.path)
        .filter(|path| !path.as_os_str().is_empty())
}

fn has_pending_undo_changes(path: &Path) -> bool {
    let mut state = undo_state();
    if let Some(entry) = state.as_mut()
        && entry.path == path
    {
        let stack_pending = entry.stack.has_pending_changes();
        return stack_pending || hd24_rust::overlay_has_pending_changes(path).unwrap_or(false);
    }
    drop(state);
    hd24_rust::overlay_has_pending_changes(path).unwrap_or(false)
}

fn pending_undo_prompt(action: &str) -> bool {
    let Some(path) = active_catalog_path() else {
        return true;
    };
    if !has_pending_undo_changes(&path) {
        return true;
    }
    if settings::auto_save_pending_changes() {
        return save_pending_undo_changes(&path);
    }
    let prompt = format!("There are pending undo changes. Save changes before {action}?");
    let choice = dialog::choice2_default(&prompt, "&Save", "&Discard", "&Cancel");
    match choice {
        Some(0) => save_pending_undo_changes(&path),
        Some(1) => discard_pending_undo_changes(&path),
        _ => false,
    }
}

fn commit_pending_undo_changes(path: &Path) -> Result<(), String> {
    commit_pending_undo_changes_with_progress(path, &mut |_percent| {})
}

fn commit_pending_undo_changes_with_progress(
    path: &Path,
    progress: &mut dyn FnMut(u8),
) -> Result<(), String> {
    let mut state = undo_state();
    if let Some(entry) = state.as_mut()
        && entry.path == path
    {
        if let Err(error) = entry.stack.sync() {
            return Err(error.to_string());
        }
        if let Err(error) =
            hd24_rust::flatten_to_base_with_progress(&mut entry.stack, path, progress)
        {
            return Err(error.to_string());
        }
        *state = None;
        return Ok(());
    }
    drop(state);
    let mut stack =
        open_undo_stack(path, OpenMode::ReadWrite).map_err(|error| error.to_string())?;
    hd24_rust::flatten_to_base_with_progress(&mut stack, path, progress)
        .map_err(|error| error.to_string())
}

fn report_pending_undo_commit(result: Result<(), String>) -> bool {
    match result {
        Ok(()) => {
            set_output("status_message", "Pending changes saved.");
            refresh_edit_menu();
            true
        }
        Err(error) => {
            dialog::alert_default(&format!("Cannot save changes: {error}"));
            false
        }
    }
}

fn commit_pending_undo_changes_for_quit() -> bool {
    let Some(path) = active_catalog_path() else {
        return true;
    };
    let writable = write_mode_error().is_none();
    if !writable || !has_pending_undo_changes(&path) {
        return true;
    }
    let index = active_drive().unwrap_or(0);
    let label = dismount_label(index);
    let mut progress = |percent| report_dismount_progress(&label, percent);
    match commit_pending_undo_changes_with_progress(&path, &mut progress) {
        Ok(()) => {
            refresh_edit_menu();
            true
        }
        Err(error) => {
            dialog::alert_default(&format!("Cannot save changes: {error}"));
            false
        }
    }
}

fn finish_quit() {
    let _ = playback_stop();
    recorder::stop();
    app::quit();
}

fn request_quit() {
    if QUIT_PROMPT_ACTIVE.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let Some(path) = active_catalog_path() else {
        finish_quit();
        QUIT_PROMPT_ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
        return;
    };
    if !has_pending_undo_changes(&path) {
        finish_quit();
        QUIT_PROMPT_ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
        return;
    }
    if settings::auto_save_pending_changes() {
        if commit_pending_undo_changes_for_quit() {
            finish_quit();
        }
        QUIT_PROMPT_ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
        return;
    }
    let prompt = "There are pending undo changes. Save changes before quitting?";
    let choice = dialog::choice2_default(prompt, "&Save", "&Discard", "&Cancel");
    match choice {
        Some(0) if commit_pending_undo_changes_for_quit() => finish_quit(),
        Some(1) if discard_pending_undo_changes(&path) => finish_quit(),
        _ => {}
    }
    QUIT_PROMPT_ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
}

fn commit_pending_undo_changes_on_unmount(label: &str) -> bool {
    let Some(path) = active_catalog_path() else {
        return true;
    };
    let writable = write_mode_error().is_none();
    if !writable || !has_pending_undo_changes(&path) {
        return true;
    }
    let mut progress = |percent| report_dismount_progress(label, percent);
    match commit_pending_undo_changes_with_progress(&path, &mut progress) {
        Ok(()) => {
            refresh_edit_menu();
            true
        }
        Err(error) => {
            dialog::alert_default(&format!("Cannot save changes: {error}"));
            false
        }
    }
}

fn commit_pending_undo_changes_on_selection() -> bool {
    let Some(path) = active_catalog_path() else {
        return true;
    };
    let writable = write_mode_error().is_none();
    if !writable || !has_pending_undo_changes(&path) {
        return true;
    }
    report_pending_undo_commit(commit_pending_undo_changes(&path))
}

fn save_pending_undo_changes(path: &Path) -> bool {
    report_pending_undo_commit(commit_pending_undo_changes(path))
}

fn discard_pending_undo_changes(path: &Path) -> bool {
    let mut state = undo_state();
    if let Some(entry) = state.as_mut()
        && entry.path == path
    {
        let _ = entry.stack.sync();
    }
    *state = None;
    drop(state);
    match open_undo_stack(path, OpenMode::ReadWrite) {
        Ok(mut stack) => {
            if let Err(error) = hd24_rust::discard_overlay(&mut stack, path) {
                dialog::alert_default(&format!("Cannot revert changes: {error}"));
                return false;
            }
            set_output("status_message", "Pending changes reverted.");
            refresh_edit_menu();
            true
        }
        Err(error) => {
            dialog::alert_default(&format!("Cannot revert changes: {error}"));
            false
        }
    }
}

fn save_changes_ui() {
    let Some(path) = active_catalog_path() else {
        show_action_error("No drive selected");
        return;
    };
    if !has_pending_undo_changes(&path) {
        set_output("status_message", "No pending changes to save.");
        return;
    }
    if save_pending_undo_changes(&path) {
        refresh_catalog(&path);
    }
}

fn revert_changes_ui() {
    let Some(path) = active_catalog_path() else {
        show_action_error("No drive selected");
        return;
    };
    if !has_pending_undo_changes(&path) {
        set_output("status_message", "No pending changes to revert.");
        return;
    }
    if dialog::choice2_default(
        "Discard all pending undo changes?",
        "&Revert",
        "&Cancel",
        "",
    ) != Some(0)
    {
        return;
    }
    if discard_pending_undo_changes(&path) {
        refresh_catalog(&path);
    }
}

fn undo_action_ui() {
    if undo_redo_blocked() {
        show_action_error("Stop playback/recording before undo");
        return;
    }
    let label = {
        let mut state = undo_state();
        let Some(entry) = state.as_mut() else {
            show_action_error("Nothing to undo");
            return;
        };
        let Some(label) = entry.stack.undo_label().map(str::to_owned) else {
            show_action_error("Nothing to undo");
            return;
        };
        if !entry.stack.undo() {
            show_action_error("Nothing to undo");
            return;
        }
        if let Err(error) = entry.stack.sync() {
            show_action_error(&format!("Cannot save undo state: {error}"));
            return;
        }
        label
    };
    if let Some(path) = active_catalog_path() {
        refresh_catalog(&path);
    } else {
        set_output("status_message", &format!("Undid {label}"));
    }
    refresh_edit_menu();
}

fn redo_action_ui() {
    if undo_redo_blocked() {
        show_action_error("Stop playback/recording before redo");
        return;
    }
    let label = {
        let mut state = undo_state();
        let Some(entry) = state.as_mut() else {
            show_action_error("Nothing to redo");
            return;
        };
        let Some(label) = entry.stack.redo_label().map(str::to_owned) else {
            show_action_error("Nothing to redo");
            return;
        };
        if !entry.stack.redo() {
            show_action_error("Nothing to redo");
            return;
        }
        if let Err(error) = entry.stack.sync() {
            show_action_error(&format!("Cannot save undo state: {error}"));
            return;
        }
        label
    };
    if let Some(path) = active_catalog_path() {
        refresh_catalog(&path);
    } else {
        set_output("status_message", &format!("Redid {label}"));
    }
    refresh_edit_menu();
}

fn menu_path_for_action(action: MenuAction) -> Option<&'static str> {
    match action {
        MenuAction::Undo => Some("&Edit/&Undo"),
        MenuAction::Redo => Some("&Edit/&Redo"),
        MenuAction::SetEditStart => Some("&Edit/Set Edit &Start"),
        MenuAction::SetEditEnd => Some("&Edit/Set Edit &End"),
        MenuAction::CopyEditRange => Some("&Edit/&Copy"),
        MenuAction::CopyMixEditRange => Some("&Edit/&Copy Mix"),
        MenuAction::ReplaceClipboard => Some("&Edit/&Replace"),
        _ => None,
    }
}

fn menu_shortcut_action(shortcut: enums::Shortcut) -> Option<MenuAction> {
    // FLTK menu shortcuts may not fire globally in this layout; handle explicitly.
    let cmd = shortcut.contains(enums::Shortcut::Ctrl);
    let shift = shortcut.contains(enums::Shortcut::Shift);
    let key = shortcut.key();
    if !cmd {
        return None;
    }
    if key == enums::Key::from_char('z') || key == enums::Key::from_char('Z') {
        if shift {
            return Some(MenuAction::Redo);
        }
        return Some(MenuAction::Undo);
    }
    if key == enums::Key::from_char('[') {
        return Some(MenuAction::SetEditStart);
    }
    if key == enums::Key::from_char(']') {
        return Some(MenuAction::SetEditEnd);
    }
    if key == enums::Key::from_char('c') || key == enums::Key::from_char('C') {
        if shift {
            return Some(MenuAction::CopyMixEditRange);
        }
        return Some(MenuAction::CopyEditRange);
    }
    if key == enums::Key::from_char('v') || key == enums::Key::from_char('V') {
        if shift {
            return None;
        }
        return Some(MenuAction::ReplaceClipboard);
    }
    None
}

fn menu_callback(menu: &mut impl MenuExt) {
    let Ok(pathname) = menu.item_pathname(None) else {
        return;
    };
    let Some(action) = menu_action(&pathname) else {
        return;
    };
    apply_menu_action(action);
}

fn apply_menu_action(action: MenuAction) {
    match action {
        MenuAction::DetectDrives => detect_drives(),
        MenuAction::OpenImage => open_image_dialog(),
        MenuAction::SelectDevice => select_device_dialog(),
        MenuAction::SaveImage => save_image_dialog(),
        MenuAction::SaveChanges => save_changes_ui(),
        MenuAction::RevertChanges => revert_changes_ui(),
        MenuAction::ExportCatalog => export_catalog_dialog(),
        MenuAction::PrintCatalog => print_catalog(),
        MenuAction::SaveMixerFile => mixer::save_dialog(),
        MenuAction::LoadMixerFile => mixer::load_dialog(),
        MenuAction::SaveMixerDrive => show_unavailable("Saving mixer settings to HD24 drive"),
        MenuAction::LoadMixerDrive => show_unavailable("Loading mixer settings from HD24 drive"),
        MenuAction::LoadHeader => load_header_dialog(),
        MenuAction::CreateHeader => create_header_dialog(),
        MenuAction::RecoverPowerFailure => recover_song_dialog(),
        MenuAction::Wavefix => show_unavailable("Wavefix"),
        MenuAction::Exit => {
            request_quit();
        }
        MenuAction::Undo => undo_action_ui(),
        MenuAction::Redo => redo_action_ui(),
        MenuAction::SetEditStart => set_edit_locate_ui(LOCATE_EDIT_IN),
        MenuAction::SetEditEnd => set_edit_locate_ui(LOCATE_EDIT_OUT),
        MenuAction::CopyEditRange => copy_edit_range_ui(),
        MenuAction::CopyMixEditRange => copy_mix_edit_range_ui(),
        MenuAction::ReplaceClipboard => replace_audio_ui(),
        MenuAction::ReverseEditRange => reverse_edit_range_ui(),
        MenuAction::FadeInEditRange => fade_edit_range_ui(FadeKind::In),
        MenuAction::FadeOutEditRange => fade_edit_range_ui(FadeKind::Out),
        MenuAction::SortSongs => sort_project_songs_ui(),
        MenuAction::GenerateSmpte => generate_ui(GenerateKind::Smpte),
        MenuAction::GenerateSilence => generate_ui(GenerateKind::Silence),
        MenuAction::GenerateClick => generate_click_ui(),
        MenuAction::Options => options_dialog_ui(),
        MenuAction::Format => format_image_dialog(),
        MenuAction::About => show_about(),
        MenuAction::SystemInfo => show_system_info(),
        MenuAction::ReportIssue => dialog::message_default(REPORT_ISSUE_TEXT),
        MenuAction::Credits => dialog::message_default(CREDITS_TEXT),
    }
}

#[cfg(test)]
mod click_ui_tests {
    use super::{click_dialog_result, parse_time_signature, tap_bpm_from_intervals_ms};

    #[test]
    fn parse_time_signature_defaults_and_values() {
        assert_eq!(parse_time_signature("3/4"), (3, 4));
        assert_eq!(parse_time_signature("6/8"), (6, 8));
        assert_eq!(parse_time_signature("bad"), (4, 4));
    }

    #[test]
    fn tap_bpm_from_intervals_averages() {
        let bpm = tap_bpm_from_intervals_ms(&[500, 500, 500]).unwrap();
        assert!((bpm - 120.0).abs() < 0.1);
    }

    #[test]
    fn click_dialog_result_parses_defaults() {
        let r = click_dialog_result("100", "140", "3/4", "2");
        assert_eq!(r.start_bpm, 100.0);
        assert_eq!(r.end_bpm, 140.0);
        assert_eq!(r.beats_per_bar, 3);
        assert_eq!(r.beat_unit, 4);
        assert_eq!(r.subdivision, 2);
    }
}
fn sort_project_target(
    catalog: &DriveCatalog,
    project_index: Option<usize>,
) -> Result<usize, &'static str> {
    if catalog.path.as_os_str().is_empty() || catalog.projects.is_empty() {
        return Err("Cannot sort project- no project selected.");
    }
    let Some(index) = project_index else {
        return Err("Cannot sort project- no project selected.");
    };
    if catalog.projects.get(index).is_none() {
        return Err("Cannot sort project- no project selected.");
    }
    Ok(index + 1)
}

fn sort_project_songs_ui() {
    let Some(catalog) = stored_catalog() else {
        dialog::alert_default("Cannot sort project- no project selected.");
        return;
    };
    let Ok(target) = sort_project_target(&catalog, choice_value_opt("project_name")) else {
        dialog::alert_default("Cannot sort project- no project selected.");
        return;
    };
    if !require_write_mode() {
        return;
    }
    match sort_project_songs(&catalog.path, target) {
        Ok(()) => {
            refresh_catalog(&catalog.path);
            select_project_and_song(target - 1, 0);
        }
        Err(error) => {
            dialog::alert_default(&format!("Cannot sort project: {error}"));
        }
    }
}

fn display_catalog_options(options: &settings::Options) -> CatalogOptions {
    CatalogOptions {
        locate_points: options.catalog_locpoints,
        song_size: options.catalog_songsize,
    }
}

fn export_catalog_options(options: &settings::Options) -> CatalogOptions {
    CatalogOptions {
        locate_points: options.catalog_locpoints,
        song_size: 0,
    }
}

fn options_dialog_ui() {
    let current = settings::options();
    let Some(updated) = options_dialog::show(&current) else {
        return;
    };
    settings::save_options(&updated);
    if let Some(catalog) = stored_catalog() {
        update_widgets(&catalog);
    }
}

fn detect_drives() {
    if !pending_undo_prompt("detecting drives") {
        return;
    }
    match detect_fst_drives() {
        Ok(drives) => match drives.into_iter().next() {
            Some(path) => refresh_catalog(&path),
            None => dialog::alert_default(
                "Sorry, during detection no valid HD24 drive was found connected to the system.\n\
                 Please switch on and connect the drive, or try another File menu option.",
            ),
        },
        Err(error) => dialog::alert_default(&format!("Cannot detect HD24 drives: {error}")),
    }
}

fn export_catalog_dialog() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return;
    }
    let Some((output, _overwrite)) = choose_save_path("Export disk catalog to file", "*.txt")
    else {
        return;
    };
    match std::fs::write(
        &output,
        catalog.catalog_text_with_options(export_catalog_options(&settings::options())),
    ) {
        Ok(()) => set_output(
            "status_message",
            &format!("Exported catalog to {}", output.display()),
        ),
        Err(error) => dialog::alert_default(&format!("Cannot write catalog file: {error}")),
    }
}

fn print_catalog() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return;
    }
    let document = catalog_print_document(
        &catalog.catalog_text_with_options(export_catalog_options(&settings::options())),
        &catalog_timestamp(),
    );
    match print_document(&document) {
        Ok(output) if output.is_empty() => {}
        Ok(output) => dialog::message_default(&output),
        Err(error) => dialog::alert_default(&error),
    }
}

fn catalog_print_document(catalog_text: &str, timestamp: &str) -> String {
    format!("     Catalog timestamp      : {timestamp}\n{catalog_text}\x0C\n")
}

fn catalog_timestamp() -> String {
    format_catalog_time(jiff::Timestamp::now().as_second())
}

fn format_catalog_time(seconds: i64) -> String {
    format_catalog_time_in(seconds, jiff::tz::TimeZone::system())
}

fn format_catalog_time_in(seconds: i64, tz: jiff::tz::TimeZone) -> String {
    let Ok(timestamp) = jiff::Timestamp::from_second(seconds) else {
        return String::new();
    };
    let zoned = timestamp.to_zoned(tz);
    zoned.strftime("%a %Y-%m-%d %H:%M:%S %Z").to_string()
}

fn print_document(document: &str) -> Result<String, String> {
    print_document_with_program(print_program(), document)
}

fn print_program() -> &'static str {
    if cfg!(windows) { "print" } else { "lp" }
}

fn print_document_path() -> PathBuf {
    let nanos = jiff::Timestamp::now().as_nanosecond();
    let sequence = PRINT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    env::temp_dir().join(format!(
        "_hd24cat-{}-{nanos}-{sequence}.txt",
        std::process::id()
    ))
}

fn print_document_with_program(program: &str, document: &str) -> Result<String, String> {
    let path = print_document_path();
    let write_result = std::fs::write(&path, document)
        .map_err(|error| format!("Cannot write catalog print file: {error}"));
    let output = match write_result {
        Ok(()) => invoke_print_program(program, &path),
        Err(error) => Err(error),
    };
    let _ = std::fs::remove_file(&path);
    output
}

fn invoke_print_program(program: &str, path: &Path) -> Result<String, String> {
    let output = ProcessCommand::new(program)
        .arg(path)
        .output()
        .map_err(|error| format!("Cannot run print program {program}: {error}"))?;
    let mut message = String::from_utf8_lossy(&output.stdout).into_owned();
    message.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok(message)
}

fn choose_save_path(title: &str, filter: &str) -> Option<(PathBuf, bool)> {
    let mut chooser = dialog::NativeFileChooser::new(dialog::NativeFileChooserType::BrowseSaveFile);
    chooser.set_title(title);
    chooser.set_filter(filter);
    if let Some(dir) = settings::last_dir("save_path") {
        let _ = chooser.set_directory(&dir);
    }
    match chooser.try_show() {
        Ok(dialog::NativeFileChooserAction::Success) => {}
        Ok(_) => return None,
        Err(error) => {
            dialog::alert_default(&format!("Cannot open file chooser: {error}"));
            return None;
        }
    }
    let output = chooser.filename();
    if output.as_os_str().is_empty() {
        return None;
    }
    settings::remember_path_dir("save_path", &output);
    let overwrite = output.exists();
    if overwrite
        && dialog::choice2_default(
            &format!("Replace {}?", output.display()),
            "&Replace",
            "&Cancel",
            "",
        ) != Some(0)
    {
        return None;
    }
    Some((output, overwrite))
}

fn show_unavailable(feature: &str) {
    set_output(
        "status_message",
        &format!("{feature} is not implemented yet."),
    );
}

fn about_message() -> String {
    format!(
        "About HD24connect\n\n\
         HD24connect version {}\n\n\
         This program was written as an independent effort,\n\
         and is neither endorsed by nor affiliated with Alesis.\n\n\
         No warranty of any kind is given or implied.\n\
         Use at your own risk.\n\n\
         If you find this program useful, please make a \n\
         donation to the author. See \n\
         http://ringbreak.dnd.utwente.nl/~mrjb/hd24tools/\n\
         Feel free to request additional features.\n\n\
         Share and enjoy!",
        env!("CARGO_PKG_VERSION")
    )
}

fn show_about() {
    dialog::message_default(&about_message());
}

fn show_system_info() {
    dialog::message_default(
        "HD24connect system info\n\
         JACK: Not present\n\
         LIBSNDFILE: Not present\n\
         PORTAUDIO: Not present",
    );
}

fn open_image_dialog() {
    let mut chooser = dialog::NativeFileChooser::new(dialog::NativeFileChooserType::BrowseFile);
    chooser.set_filter("Drive Images\t*.{img,bin,h24,hd24}");
    if let Some(dir) = settings::last_dir("open_image") {
        let _ = chooser.set_directory(&dir);
    }
    match chooser.try_show() {
        Ok(dialog::NativeFileChooserAction::Success) => {
            let path = chooser.filename();
            settings::remember_path_dir("open_image", &path);
            open_image_path(&path);
        }
        Ok(_) => {}
        Err(error) => {
            dialog::alert_default(&format!("Cannot open file chooser: {error}"));
        }
    }
}

fn open_image_path(path: &Path) {
    if !pending_undo_prompt("opening another image") {
        return;
    }
    match open_catalog_with_options_and_probe(path, CatalogOpenOptions::new(selected_open_mode())) {
        Ok(()) => return,
        Err(error) if is_invalid_catalog_error(&error) => {}
        Err(error) => {
            dialog::alert_default(&format!("Cannot open {}: {error}", path.display()));
            return;
        }
    }
    if !yes_no(INVALID_IMAGE_MESSAGE) {
        return;
    }
    let header_path = if yes_no(LOAD_HEADER_QUESTION) {
        choose_header_file()
    } else {
        None
    };
    if open_catalog_with_options_and_probe(path, CatalogOpenOptions::forced(selected_open_mode()))
        .is_err()
    {
        dialog::alert_default(CANNOT_OPEN_DEVICE_IMAGE_MESSAGE);
        return;
    }
    if let Some(header_path) = header_path {
        let _ = load_header(&header_path);
    }
}

fn select_device_dialog() {
    let current = stored_catalog()
        .map(|catalog| catalog.path.display().to_string())
        .unwrap_or_else(|| "-".to_owned());
    let devices = system_block_devices().unwrap_or_default();
    let choices = if devices.is_empty() {
        "(none detected)".to_owned()
    } else {
        devices
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let prompt =
        format!("Choose HD24 device\nCurrent device:\n{current}\nChoose device:\n{choices}");
    let default = devices
        .first()
        .cloned()
        .unwrap_or_else(|| PathBuf::from(&current));
    let Some(value) = dialog::input_default(&prompt, &default.to_string_lossy()) else {
        return;
    };
    let path = PathBuf::from(value);
    if path.as_os_str().is_empty() {
        return;
    }
    open_device_path(&path);
}

fn open_device_path(path: &Path) {
    match open_catalog_with_options_and_probe(path, CatalogOpenOptions::new(selected_open_mode())) {
        Ok(()) => return,
        Err(error) if is_invalid_catalog_error(&error) => {}
        Err(_) => {
            dialog::alert_default(CANNOT_OPEN_DEVICE_MESSAGE);
            return;
        }
    }
    if !yes_no(INVALID_DEVICE_MESSAGE) {
        return;
    }
    if open_catalog_with_options_and_probe(path, CatalogOpenOptions::forced(selected_open_mode()))
        .is_err()
    {
        dialog::alert_default(CANNOT_OPEN_DEVICE_MESSAGE);
        return;
    }
    if yes_no(LOAD_HEADER_QUESTION)
        && let Some(header_path) = choose_header_file()
    {
        let _ = load_header(&header_path);
    }
}

fn choose_header_file() -> Option<PathBuf> {
    let mut chooser = dialog::NativeFileChooser::new(dialog::NativeFileChooserType::BrowseFile);
    chooser.set_filter("Drive Images\t*.{img,bin,h24,hd24}");
    if let Some(dir) = settings::last_dir("open_header") {
        let _ = chooser.set_directory(&dir);
    }
    match chooser.try_show() {
        Ok(dialog::NativeFileChooserAction::Success) => {
            let path = chooser.filename();
            if path.as_os_str().is_empty() {
                None
            } else {
                settings::remember_path_dir("open_header", &path);
                Some(path)
            }
        }
        Ok(_) => None,
        Err(error) => {
            dialog::alert_default(&format!("Cannot open file chooser: {error}"));
            None
        }
    }
}

fn yes_no(prompt: &str) -> bool {
    dialog::choice2_default(prompt, "No", "Yes", "") == Some(1)
}

fn is_invalid_catalog_error(error: &hd24_rust::SectorError) -> bool {
    matches!(
        error,
        hd24_rust::SectorError::InvalidSuperblock(_)
            | hd24_rust::SectorError::InvalidMetadata(_)
            | hd24_rust::SectorError::OutOfRange { .. }
    )
}

fn save_image_dialog() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return;
    }
    let Some((output, overwrite)) = choose_save_path("Save drive image", "*.{h24,img,bin}") else {
        return;
    };
    save_image(&output, overwrite);
}

fn save_image(output: &Path, overwrite: bool) {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return;
    }
    match save_drive_image(&catalog.path, output, overwrite) {
        Ok(sectors) => set_output(
            "status_message",
            &format!("Saved {sectors} sectors to {}", output.display()),
        ),
        Err(error) => dialog::alert_default(&format!("Cannot save image: {error}")),
    }
}

fn format_image_dialog() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return;
    }
    let prompt = format!(
        "Format {}? All projects and songs will be replaced.",
        catalog.path.display()
    );
    if dialog::choice2_default(&prompt, "&Format", "&Cancel", "") != Some(0) {
        return;
    }
    if dialog::choice2_default(
        "This cannot be undone. Continue?",
        "&Continue",
        "&Cancel",
        "",
    ) != Some(0)
    {
        return;
    }
    let Some(volume) = dialog::input_default("Volume name", &catalog.volume_name) else {
        return;
    };
    let default_project = catalog
        .projects
        .first()
        .map_or("Proj Name", |project| project.name.as_str());
    let Some(project) = dialog::input_default("Initial project name", default_project) else {
        return;
    };
    format_selected_image(&catalog.path, volume.trim(), project.trim());
}

fn format_selected_image(path: &Path, volume_name: &str, project_name: &str) {
    if !require_write_mode() {
        return;
    }
    if volume_name.is_empty() || project_name.is_empty() {
        dialog::alert_default("The volume and project names cannot be empty.");
        return;
    }
    match format_image(path, volume_name, project_name) {
        Ok(_) => refresh_catalog(path),
        Err(error) => dialog::alert_default(&format!("Cannot format image: {error}")),
    }
}

fn create_header_dialog() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return;
    }
    let mut chooser = dialog::NativeFileChooser::new(dialog::NativeFileChooserType::BrowseSaveFile);
    chooser.set_filter("*.h24");
    if let Some(dir) = settings::last_dir("save_image") {
        let _ = chooser.set_directory(&dir);
    }
    match chooser.try_show() {
        Ok(dialog::NativeFileChooserAction::Success) => {}
        Ok(_) => return,
        Err(error) => {
            dialog::alert_default(&format!("Cannot open file chooser: {error}"));
            return;
        }
    }
    let output = chooser.filename();
    if output.as_os_str().is_empty() {
        return;
    }
    settings::remember_path_dir("save_image", &output);
    let overwrite = output.exists();
    if overwrite && !yes_no(CREATE_HEADER_OVERWRITE_MESSAGE) {
        return;
    }
    save_header(&output, overwrite);
}

fn save_header(output: &Path, overwrite: bool) {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return;
    }
    match save_header_file(&catalog.path, output, overwrite) {
        Ok(_) => set_output("status_message", CREATE_HEADER_SUCCESS_MESSAGE),
        Err(_) => dialog::alert_default(CREATE_HEADER_FAILURE_MESSAGE),
    }
}

fn load_header_dialog() {
    if let Some(path) = choose_header_file() {
        let _ = load_header(&path);
    }
}

fn load_header(header_path: &Path) -> Result<(), hd24_rust::SectorError> {
    match install_header(header_path) {
        Ok(()) => Ok(()),
        Err(error) => {
            dialog::alert_default(LOAD_HEADER_FAILURE_MESSAGE);
            Err(error)
        }
    }
}

fn recover_song_dialog() {
    let Some((_catalog, _project_index, _song_index, song)) =
        selected_song_with_message(RECOVER_FIRST_SELECT_MESSAGE)
    else {
        return;
    };
    if song.write_protected {
        dialog::alert_default("The selected song is write protected.");
        return;
    }
    let locate_index = choice_value("song_locate_points");
    if locate_index <= 0 {
        dialog::alert_default("Select a locate point that marks the recovered length.");
        return;
    }
    let Some(wamples) = song
        .locate_point_wamples
        .get((locate_index - 1) as usize)
        .copied()
    else {
        dialog::alert_default("The selected locate point has no wample position.");
        return;
    };
    if dialog::choice2_default(
        &format!("Recover the song to {wamples} wamples in a temporary header?"),
        "&Recover",
        "&Cancel",
        "",
    ) != Some(0)
    {
        return;
    }
    recover_song(wamples);
}

fn recover_song(wamples: u32) {
    let Some((catalog, project_index, song_index, song)) =
        selected_song_with_message(RECOVER_FIRST_SELECT_MESSAGE)
    else {
        return;
    };
    if song.write_protected {
        dialog::alert_default("The selected song is write protected.");
        return;
    }
    let header = temporary_header_path();
    match recover_song_from_power_failure(
        &catalog.path,
        &header,
        project_index + 1,
        song_index,
        wamples,
    ) {
        Ok(actual) => {
            if install_header(&header).is_err() {
                dialog::alert_default(RECOVER_HEADER_FAILURE_MESSAGE);
                return;
            }
            set_output(
                "status_message",
                &format!("Recovered length: {actual} wamples."),
            );
        }
        Err(_) => dialog::alert_default(RECOVER_HEADER_FAILURE_MESSAGE),
    }
}

fn orphans() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    match find_orphan_clusters(&catalog.path) {
        Ok(clusters) => set_output(
            "status_message",
            &format!("Orphan clusters: {} {:?}", clusters.len(), clusters),
        ),
        Err(error) => dialog::alert_default(&format!("Cannot find orphan clusters: {error}")),
    }
}

fn recover_orphans() {
    let Some((catalog, project_index, song_index, song)) = selected_song("recover orphans") else {
        return;
    };
    if song.write_protected {
        dialog::alert_default("The selected song is write protected.");
        return;
    }
    if !require_write_mode() {
        return;
    }
    match recover_orphan_clusters(&catalog.path, project_index + 1, song_index) {
        Ok(count) => {
            refresh_catalog(&catalog.path);
            set_output(
                "status_message",
                &format!("Appended {count} orphan cluster(s) to the selected song."),
            );
        }
        Err(error) => dialog::alert_default(&format!("Cannot recover orphan clusters: {error}")),
    }
}

fn temporary_header_path() -> PathBuf {
    let nanos = jiff::Timestamp::now().as_nanosecond();
    std::env::temp_dir().join(format!(
        "hd24connect_livefix_{}_{}.h24",
        std::process::id(),
        nanos
    ))
}

fn refresh_catalog(path: &Path) {
    if let Err(error) =
        open_catalog_with_options(path, CatalogOpenOptions::new(selected_open_mode()))
    {
        dialog::alert_default(&format!("Cannot open {}: {error}", path.display()));
    }
}

fn open_catalog_with_undo_stack(
    path: &Path,
    options: CatalogOpenOptions,
) -> Result<DriveCatalog, hd24_rust::SectorError> {
    let mut state = undo_state();
    if let Some(entry) = state.as_mut()
        && entry.path == path
    {
        return DriveCatalog::open_with_source(&mut entry.stack, path, options);
    }
    drop(state);
    DriveCatalog::open_with_options(path, options)
}

fn reload_catalog_without_ui(path: &Path) -> Result<DriveCatalog, hd24_rust::SectorError> {
    let catalog = open_catalog_with_undo_stack(path, current_catalog_options(path))?;
    store_catalog(catalog.clone());
    Ok(catalog)
}

fn current_catalog_options(path: &Path) -> CatalogOpenOptions {
    let current = stored_catalog();
    let (header_path, forced) = current
        .as_ref()
        .filter(|catalog| catalog.path == path)
        .map(|catalog| (catalog.header_path.clone(), catalog.forced))
        .unwrap_or((None, false));
    CatalogOpenOptions {
        mode: selected_open_mode(),
        header_path,
        force: forced,
    }
}

fn reload_catalog_and_probe(path: &Path) -> Result<(), hd24_rust::SectorError> {
    open_catalog_with_options_and_probe(path, current_catalog_options(path))
}

fn install_header(header_path: &Path) -> Result<(), hd24_rust::SectorError> {
    let Some(current) = stored_catalog() else {
        return Err(hd24_rust::SectorError::Unsupported("no drive selected"));
    };
    if current.path.as_os_str().is_empty() {
        return Err(hd24_rust::SectorError::Unsupported("no drive selected"));
    }
    let options = CatalogOpenOptions {
        mode: selected_open_mode(),
        header_path: Some(header_path.to_path_buf()),
        force: current.forced,
    };
    open_catalog_with_options_and_probe(&current.path, options)
}

fn open_catalog_with_options(
    path: &Path,
    options: CatalogOpenOptions,
) -> Result<(), hd24_rust::SectorError> {
    let catalog = open_catalog_with_undo_stack(path, options)?;
    let index = active_drive().unwrap_or(0);
    mount_catalog(index, &catalog);
    Ok(())
}

fn open_catalog_with_options_and_probe(
    path: &Path,
    options: CatalogOpenOptions,
) -> Result<(), hd24_rust::SectorError> {
    let catalog = open_catalog_with_undo_stack(path, options.clone())?;
    let index = active_drive().unwrap_or(0);
    mount_catalog(index, &catalog);
    refresh_mount_speed(&catalog, &options);
    Ok(())
}

fn create_new_image_ui() {
    let mut chooser = dialog::NativeFileChooser::new(dialog::NativeFileChooserType::BrowseSaveFile);
    chooser.set_filter("*.h24");
    if let Some(dir) = settings::last_dir("new_image") {
        let _ = chooser.set_directory(&dir);
    }
    match chooser.try_show() {
        Ok(dialog::NativeFileChooserAction::Success) => {}
        Ok(_) => return,
        Err(error) => {
            dialog::alert_default(&format!("Cannot open file chooser: {error}"));
            return;
        }
    }
    let path = chooser.filename();
    if path.as_os_str().is_empty() {
        return;
    }
    settings::remember_path_dir("new_image", &path);
    let Some(size) = dialog::input_default("New image size", "40G") else {
        return;
    };
    let Ok(total_sectors) = sectors_for_size(&size) else {
        dialog::alert_default(&format!("Invalid image size: {size}"));
        return;
    };
    let Some(volume) = dialog::input_default("Volume name", "Drive Name") else {
        return;
    };
    let Some(project) = dialog::input_default("Initial project name", "Proj Name") else {
        return;
    };
    let volume = volume.trim();
    let project = project.trim();
    if volume.is_empty() || project.is_empty() {
        dialog::alert_default("The volume and project names cannot be empty.");
        return;
    }
    if path.exists()
        && dialog::choice2_default(
            &format!("Replace {}?", path.display()),
            "&Replace",
            "&Cancel",
            "",
        ) != Some(0)
    {
        return;
    }
    match create_new_image(&path, total_sectors, volume, project) {
        Ok(()) => refresh_catalog(&path),
        Err(error) => dialog::alert_default(&error),
    }
}

fn create_new_image(
    path: &Path,
    total_sectors: u32,
    volume_name: &str,
    project_name: &str,
) -> Result<(), String> {
    let params = FormatParams {
        total_sectors,
        volume_name: volume_name.to_owned(),
        project_name: project_name.to_owned(),
    };
    create_smart_hd24_image(path, &params, true)
        .map(|_| ())
        .map_err(|error| format!("Cannot create {}: {error}", path.display()))
}

fn create_project_ui() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return;
    }
    if !require_write_mode() {
        return;
    }
    let Some(name) = dialog::input_default("New project", "New Project") else {
        return;
    };
    let name = name.trim();
    if name.is_empty() {
        dialog::alert_default("The project name cannot be empty.");
        return;
    }
    if dialog::choice2_default("Create the new project on disk?", "&Create", "&Cancel", "")
        != Some(0)
    {
        return;
    }
    match create_project(&catalog.path, name) {
        Ok(index) => {
            refresh_catalog(&catalog.path);
            if let Some(mut choice) = app::widget_from_id::<menu::Choice>("project_name") {
                choice.set_value((index - 1) as i32);
            }
            refresh_song_choice();
        }
        Err(error) => dialog::alert_default(&format!("Cannot create project: {error}")),
    }
}

fn selected_song(purpose: &str) -> Option<(DriveCatalog, usize, usize, SongCatalog)> {
    selected_song_with_message(&format!("Select a single song to {purpose}."))
}

fn selected_song_with_message(message: &str) -> Option<(DriveCatalog, usize, usize, SongCatalog)> {
    let catalog = stored_catalog()?;
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return None;
    }
    let project_index = choice_value("project_name").max(0) as usize;
    let Some(project) = catalog.projects.get(project_index) else {
        dialog::alert_default("No project is selected.");
        return None;
    };
    let song_index = choice_value("song_name");
    if song_index <= 0 {
        dialog::alert_default(message);
        return None;
    }
    let Some(song) = project.songs.get((song_index - 1) as usize).cloned() else {
        dialog::alert_default("No song is selected.");
        return None;
    };
    Some((catalog, project_index, song_index as usize, song))
}

fn create_song_ui() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return;
    }
    let project_index = choice_value("project_name").max(0) as usize;
    if catalog.projects.get(project_index).is_none() {
        dialog::alert_default("No project is selected.");
        return;
    }
    if !require_write_mode() {
        return;
    }
    let Some(params) = new_song::show() else {
        return;
    };
    match create_song(
        &catalog.path,
        project_index + 1,
        &params.name,
        params.sample_rate,
        params.tracks,
    ) {
        Ok(song_index) => {
            if params.wamples > 0 {
                match set_song_length(
                    &catalog.path,
                    project_index + 1,
                    song_index,
                    params.wamples,
                    true,
                ) {
                    Ok(actual) if actual == params.wamples => {}
                    Ok(_) => {
                        refresh_catalog(&catalog.path);
                        dialog::alert_default("Not enough space on HD24 drive.");
                        return;
                    }
                    Err(error) => {
                        dialog::alert_default(&format!("Cannot lengthen song: {error}"));
                        return;
                    }
                }
            }
            refresh_catalog(&catalog.path);
            select_project_and_song(project_index, song_index);
        }
        Err(error) => dialog::alert_default(&format!("Cannot create song: {error}")),
    }
}

fn delete_song_ui() {
    let Some((catalog, project_index, song_index, song)) = selected_song("delete") else {
        return;
    };
    if !require_write_mode() {
        return;
    }
    if dialog::choice2_default(
        &format!("Delete song \"{}\"? This cannot be undone.", song.name),
        "&Delete",
        "&Cancel",
        "",
    ) != Some(0)
    {
        return;
    }
    match delete_song(&catalog.path, project_index + 1, song_index) {
        Ok(()) => {
            refresh_catalog(&catalog.path);
            let remaining = stored_catalog().map_or(0, |catalog| {
                catalog
                    .projects
                    .get(project_index)
                    .map_or(0, |project| project.songs.len())
            });
            let next_song = if remaining == 0 {
                0
            } else {
                song_index.min(remaining)
            };
            select_project_and_song(project_index, next_song);
        }
        Err(error) => dialog::alert_default(&format!("Cannot delete song: {error}")),
    }
}

fn select_project_and_song(project_index: usize, song_index: usize) {
    if let Some(mut choice) = app::widget_from_id::<menu::Choice>("project_name") {
        choice.set_value(project_index as i32);
    }
    persist_project_selection();
    refresh_song_choice();
    if let Some(mut choice) = app::widget_from_id::<menu::Choice>("song_name") {
        choice.set_value(song_index as i32);
    }
    persist_song_selection();
    refresh_song_info();
}

fn delete_project_ui() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return;
    }
    let index = choice_value("project_name").max(0) as usize;
    let Some(project) = catalog.projects.get(index) else {
        dialog::alert_default("No project is selected.");
        return;
    };
    if catalog.projects.len() <= 1 {
        dialog::alert_default("A drive must contain at least one project.");
        return;
    }
    if !project.songs.is_empty() {
        dialog::alert_default("Delete the project's songs before deleting the project.");
        return;
    }
    if !require_write_mode() {
        return;
    }
    if dialog::choice2_default(
        &format!(
            "Delete project \"{}\"? This cannot be undone.",
            project.name
        ),
        "&Delete",
        "&Cancel",
        "",
    ) != Some(0)
    {
        return;
    }
    match delete_project(&catalog.path, index + 1) {
        Ok(()) => refresh_catalog(&catalog.path),
        Err(error) => dialog::alert_default(&format!("Cannot delete project: {error}")),
    }
}

fn rename_drive() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return;
    }
    if !require_write_mode() {
        return;
    }
    let Some(name) = dialog::input_default("Rename drive", &catalog.volume_name) else {
        return;
    };
    let name = name.trim();
    if name.is_empty() {
        dialog::alert_default("The drive name cannot be empty.");
        return;
    }
    if dialog::choice2_default("Write the new drive name to disk?", "&Write", "&Cancel", "")
        != Some(0)
    {
        return;
    }
    match set_volume_name(&catalog.path, name) {
        Ok(()) => refresh_catalog(&catalog.path),
        Err(error) => dialog::alert_default(&format!("Cannot rename drive: {error}")),
    }
}

fn rename_project() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    if catalog.path.as_os_str().is_empty() {
        dialog::alert_default("No drive is selected.");
        return;
    }
    let index = choice_value("project_name").max(0) as usize;
    let Some(project) = catalog.projects.get(index) else {
        dialog::alert_default("No project is selected.");
        return;
    };
    if !require_write_mode() {
        return;
    }
    let Some(name) = dialog::input_default("Rename project", &project.name) else {
        return;
    };
    let name = name.trim();
    if name.is_empty() {
        dialog::alert_default("The project name cannot be empty.");
        return;
    }
    if dialog::choice2_default(
        "Write the new project name to disk?",
        "&Write",
        "&Cancel",
        "",
    ) != Some(0)
    {
        return;
    }
    match set_project_name(&catalog.path, index + 1, name) {
        Ok(()) => refresh_catalog(&catalog.path),
        Err(error) => dialog::alert_default(&format!("Cannot rename project: {error}")),
    }
}

fn rename_song() {
    let Some((catalog, project_index, song_index, song)) = selected_song("rename") else {
        return;
    };
    if !require_write_mode() {
        return;
    }
    let Some(name) = dialog::input_default("Rename song", &song.name) else {
        return;
    };
    let name = name.trim();
    if name.is_empty() {
        dialog::alert_default("The song name cannot be empty.");
        return;
    }
    if dialog::choice2_default("Write the new song name to disk?", "&Write", "&Cancel", "")
        != Some(0)
    {
        return;
    }
    match set_song_name(&catalog.path, project_index + 1, song_index, name) {
        Ok(()) => refresh_catalog(&catalog.path),
        Err(error) => dialog::alert_default(&format!("Cannot rename song: {error}")),
    }
}

fn write_protect_prompt(protected: bool) -> &'static str {
    if protected {
        return "Write-protect song on disk?";
    }
    "Write-enable song on disk?"
}

fn write_protect_confirmed(choice: Option<i32>) -> bool {
    choice == Some(0)
}

fn update_track_slip_controls() {
    let active = choice_value_opt("song_track_slip").is_some() && !recording_is_active();
    for id in [
        "song_edit_track_slip",
        "song_track_slip_minus",
        "song_track_slip_reset",
        "song_track_slip_plus",
    ] {
        set_button_active(id, active);
    }
}

fn populate_track_slips(song: &SongCatalog) {
    let Some(mut choice) = app::widget_from_id::<menu::Choice>("song_track_slip") else {
        return;
    };
    choice.clear();
    for (index, slip) in song.track_slips.iter().enumerate() {
        choice.add_choice(&track_slip_edit::label(
            index + 1,
            *slip,
            song.effective_rate(),
        ));
    }
    if song.track_slips.is_empty() {
        choice.deactivate();
        return;
    }
    choice.activate();
    choice.set_value(0);
}

fn refresh_track_slip_widgets(project_index: usize, song_index: usize, track: usize) {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    let song = catalog
        .projects
        .get(project_index)
        .and_then(|project| project.songs.get(song_index - 1));
    if let Some(song) = song {
        let mut song = song.clone();
        song.track_slips = effective_track_slips(
            &catalog.path,
            project_index + 1,
            song_index,
            &song.track_slips,
        );
        populate_track_slips(&song);
    }
    if let Some(mut choice) = app::widget_from_id::<menu::Choice>("song_track_slip") {
        choice.set_value((track - 1) as i32);
    }
    update_snapshot();
}

fn edit_track_slip_ui() {
    let Some((catalog, project_index, song_index, song)) = selected_song("edit track slip") else {
        return;
    };
    let Some(track) = choice_value_opt("song_track_slip") else {
        return;
    };
    let Some(samples) = pending_track_slip(&catalog.path, project_index + 1, song_index, track)
        .or_else(|| song.track_slips.get(track).copied())
    else {
        return;
    };
    if song.write_protected {
        set_output("status_message", "Song is write protected");
        return;
    }
    let Some(samples) = track_slip_edit::show(track + 1, samples, song.effective_rate()) else {
        return;
    };
    set_track_slip(track + 1, samples);
}

fn track_slip_step_samples(rate: u32) -> i32 {
    i32::try_from((hd24_rust::track_slip_rate(rate) / 4000).max(1)).unwrap_or(1)
}

fn reset_selected_track_slip() {
    let Some(track) = choice_value_opt("song_track_slip") else {
        return;
    };
    set_track_slip(track + 1, 0);
}

fn step_selected_track_slip(direction: i32) {
    let Some((catalog, project_index, song_index, song)) = selected_song("step track slip for")
    else {
        set_output("status_message", "No song selected");
        return;
    };
    let Some(track) = choice_value_opt("song_track_slip") else {
        return;
    };
    let Some(current) = pending_track_slip(&catalog.path, project_index + 1, song_index, track)
        .or_else(|| song.track_slips.get(track).copied())
    else {
        return;
    };
    let step = track_slip_step_samples(song.effective_rate()).saturating_mul(direction);
    set_track_slip(track + 1, current.saturating_add(step));
}

fn set_track_slip(track: usize, samples: i32) {
    if recording_is_active() {
        set_output(
            "status_message",
            "Track slip cannot be changed during recording",
        );
        update_snapshot();
        return;
    }
    let Some((catalog, project_index, song_index, song)) = selected_song("set track slip for")
    else {
        set_output("status_message", "No song selected");
        return;
    };
    if track == 0 || track > song.track_slips.len() {
        set_output("status_message", "Invalid track number");
        return;
    }
    if song.write_protected {
        set_output("status_message", "Song is write protected");
        return;
    }
    if write_mode_error().is_some() {
        set_output("status_message", "Drive is read-only");
        return;
    }
    let limit = hd24_rust::track_slip_limit(song.effective_rate());
    let samples = samples.clamp(-limit, limit);
    let playing = playback_is_playing();
    if !playing {
        if let Err(error) = set_song_track_slip(
            &catalog.path,
            project_index + 1,
            song_index,
            track - 1,
            samples,
        ) {
            set_output("status_message", &format!("Cannot set track slip: {error}"));
            return;
        }
        refresh_catalog(&catalog.path);
    }
    if playing {
        queue_pending_track_slip(
            &catalog.path,
            project_index + 1,
            song_index,
            track - 1,
            samples,
        );
    }
    let slips = effective_track_slips(
        &catalog.path,
        project_index + 1,
        song_index,
        &song.track_slips,
    );
    set_output(
        "status_message",
        &format!("Track {track} slip: {samples} samples"),
    );
    refresh_track_slip_widgets(project_index, song_index, track);
    if let Err(error) =
        reload_playback_renderer(&catalog.path, project_index + 1, song_index, &slips)
    {
        set_output(
            "status_message",
            &format!("Cannot refresh playback: {error}"),
        );
    }
    update_snapshot();
}
fn padlock_toggle_target() -> Option<bool> {
    if !recorder_is_idle() {
        return None;
    }
    let widget = app::widget_from_id::<button::CheckButton>("song_write_protected")?;
    if !widget.active() {
        return None;
    }
    Some(!widget.value())
}

fn toggle_song_write_protection_from_display() {
    let Some(target) = padlock_toggle_target() else {
        return;
    };
    let Some(widget) = app::widget_from_id::<button::CheckButton>("song_write_protected") else {
        return;
    };
    widget.set_checked(target);
    update_song_write_protection();
}

fn update_song_write_protection() {
    let Some(widget) = app::widget_from_id::<button::CheckButton>("song_write_protected") else {
        return;
    };
    let protected = widget.value();
    let Some((catalog, project_index, song_index, song)) = selected_song("update song lock status")
    else {
        set_check_button("song_write_protected", false, false);
        return;
    };
    if !require_write_mode() {
        set_check_button("song_write_protected", song.write_protected, true);
        return;
    }
    let prompt = write_protect_prompt(protected);
    let choice = dialog::choice2_default(prompt, "&Yes", "&No", "");
    if !write_protect_confirmed(choice) {
        set_check_button("song_write_protected", song.write_protected, true);
        return;
    }
    match set_song_write_protected(&catalog.path, project_index + 1, song_index, protected) {
        Ok(()) => {
            refresh_catalog(&catalog.path);
            select_project_and_song(project_index, song_index);
        }
        Err(error) => {
            set_check_button("song_write_protected", song.write_protected, true);
            dialog::alert_default(&format!("Cannot update song lock status: {error}"));
        }
    }
}

fn update_song_sample_rate() {
    let Some((catalog, project_index, song_index, song)) =
        selected_song("re-stamp the sample rate for")
    else {
        return;
    };
    let Some(mut sample_rate_output) = app::widget_from_id::<output::Output>("song_sample_rate")
    else {
        return;
    };
    let current = song.sample_rate.to_string();
    let (new_rate, confirm_message) = match song.sample_rate {
        44_100 => (48_000u32, "Re-stamp song as 48000Hz on disk?"),
        48_000 => (44_100u32, "Re-stamp song as 44100Hz on disk?"),
        88_200 => (96_000u32, "Re-stamp song as 96000Hz on disk?"),
        96_000 => (88_200u32, "Re-stamp song as 88200Hz on disk?"),
        _ => {
            sample_rate_output.set_value(&current);
            return;
        }
    };

    sample_rate_output.set_value(&new_rate.to_string());
    let confirmed = dialog::choice2_default(confirm_message, "&Yes", "&No", "") == Some(0);
    if !confirmed {
        sample_rate_output.set_value(&current);
        return;
    }
    if !require_write_mode() {
        sample_rate_output.set_value(&current);
        return;
    }

    match set_song_sample_rate(&catalog.path, project_index + 1, song_index, new_rate) {
        Ok(()) => {
            let effective_rate = if new_rate >= 88_200 {
                new_rate / 2
            } else {
                new_rate
            };
            mixer::state();
            let mut state = mixer::state();
            state.sample_rate = effective_rate;
            mixer::set_state(state);
            refresh_catalog(&catalog.path);
            select_project_and_song(project_index, song_index);
            update_copy_sample_rate_stamp(new_rate);
        }
        Err(error) => {
            sample_rate_output.set_value(&current);
            dialog::alert_default(&format!("Cannot update sample rate: {error}"));
        }
    }
}

fn update_copy_sample_rate_stamp(sample_rate: u32) {
    let rate = sample_rate.to_string();
    set_input("copy_sample_rate", &rate);
    let Some(mut choice) = app::widget_from_id::<menu::Choice>("copy_ratechoice") else {
        return;
    };
    let idx = match sample_rate {
        44_100 => 0,
        48_000 => 1,
        88_200 => 2,
        96_000 => 3,
        _ => 4,
    };
    choice.set_value(idx);
}

fn lengthen_song(wamples: u32, silence_new: bool) {
    let Some((catalog, project_index, song_index, song)) = selected_song("lengthen") else {
        return;
    };
    if song.write_protected {
        dialog::alert_default("The selected song is write protected.");
        return;
    }
    if !require_write_mode() {
        return;
    }
    match set_song_length(
        &catalog.path,
        project_index + 1,
        song_index,
        wamples,
        silence_new,
    ) {
        Ok(actual) => {
            refresh_catalog(&catalog.path);
            select_project_and_song(project_index, song_index);
            set_output(
                "status_message",
                &format!("Length set to {actual} wamples."),
            );
        }
        Err(error) => dialog::alert_default(&format!("Cannot lengthen song: {error}")),
    }
}

fn wamples_from_seconds(sample_rate: u32, seconds: u32) -> Option<u32> {
    let effective_rate = if sample_rate >= 88_200 {
        sample_rate / 2
    } else {
        sample_rate
    };
    if effective_rate == 0 {
        return None;
    }
    u64::from(seconds)
        .checked_mul(u64::from(effective_rate))
        .and_then(|value| u32::try_from(value).ok())
}

fn update_widgets(catalog: &DriveCatalog) {
    store_catalog(catalog.clone());
    set_drive_name(&catalog.volume_name);
    set_output("drive_version", &catalog.fs_version);
    set_output("drive_projects", &catalog.project_count.to_string());
    refresh_free_space();
    set_catalog_text(
        &catalog.catalog_text_with_options(display_catalog_options(&settings::options())),
    );
    let has_drive = !catalog.path.as_os_str().is_empty();
    set_button_active("drive_rename", has_drive);
    set_button_active("drive_new_image", true);
    set_button_active("project_create", has_drive);
    set_button_active("project_rename", !catalog.projects.is_empty());
    populate_project_choice(catalog);
    let status = if !catalog.path.as_os_str().is_empty() {
        "Ready"
    } else if active_drive().is_some() {
        "No image selected"
    } else {
        "No drive selected"
    };
    set_output("status_message", status);
    refresh_drive_buttons();
    refresh_hd24_to_hd24_targets();
    update_snapshot();
}

fn populate_project_choice(catalog: &DriveCatalog) {
    let Some(mut choice) = app::widget_from_id::<menu::Choice>("project_name") else {
        return;
    };
    choice.clear();
    for project in &catalog.projects {
        choice.add_choice(&project.name);
    }
    if catalog.projects.is_empty() {
        choice.deactivate();
        refresh_song_choice();
        return;
    }
    choice.activate();
    let mut selected = 0;
    if !catalog.path.as_os_str().is_empty()
        && let Some(index) = last_project_index(&catalog.path).ok().flatten()
    {
        selected = index;
    }
    selected = selected.min(catalog.projects.len() - 1);
    choice.set_value(selected as i32);
    refresh_song_choice();
}

fn refresh_song_choice() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    let Some(mut choice) = app::widget_from_id::<menu::Choice>("song_name") else {
        return;
    };
    choice.clear();
    let project_index = choice_value("project_name").max(0) as usize;
    let Some(project) = catalog.projects.get(project_index) else {
        choice.add_choice("-- Empty project --");
        choice.set_value(0);
        choice.deactivate();
        set_output("project_songs", "");
        set_button_active("project_delete", false);
        set_button_active("song_create", false);
        clear_song_info();
        update_snapshot();
        return;
    };
    set_output("project_songs", &project.songs.len().to_string());
    set_button_active(
        "project_delete",
        catalog.projects.len() > 1 && project.songs.is_empty(),
    );
    set_button_active("song_create", true);
    let labels = song_choice_labels(project);
    for label in &labels {
        choice.add_choice(label);
    }
    if project.songs.is_empty() {
        choice.set_value(0);
        choice.deactivate();
        clear_song_info();
        update_snapshot();
        return;
    }
    choice.activate();
    let mut selected = 1;
    if !catalog.path.as_os_str().is_empty()
        && let Some(song_id) = last_song_index(&catalog.path, project_index + 1)
            .ok()
            .flatten()
    {
        selected = song_id;
    }
    selected = selected.clamp(1, project.songs.len());
    choice.set_value(selected as i32);
    refresh_song_info();
}

fn song_choice_labels(project: &ProjectCatalog) -> Vec<String> {
    if project.songs.is_empty() {
        return vec!["-- Empty project --".to_owned()];
    }
    let mut labels = Vec::with_capacity(project.songs.len() + 1);
    labels.push("-- All songs --".to_owned());
    for (index, song) in project.songs.iter().enumerate() {
        labels.push(format!("{}: {}", index + 1, song.name));
    }
    labels
}

fn refresh_song_info() {
    let _ = playback_stop();
    let Some(catalog) = stored_catalog() else {
        return;
    };
    let project_index = choice_value("project_name").max(0) as usize;
    let Some(project) = catalog.projects.get(project_index) else {
        clear_song_info();
        update_snapshot();
        return;
    };
    let song_index = choice_value("song_name");
    if song_index <= 0 {
        clear_song_info();
        update_snapshot();
        return;
    }
    let Some(song) = project.songs.get((song_index - 1) as usize) else {
        clear_song_info();
        update_snapshot();
        return;
    };
    set_output_state("song_tracks", &song.logical_channels.to_string(), true);
    set_output_state("song_duration", &song.duration, true);
    set_output_state("song_sample_rate", &song.sample_rate.to_string(), true);
    set_output_state("song_bit_depth", &song.bit_depth.to_string(), true);
    set_output_state("song_messages", "No messages.", true);
    set_check_button("song_write_protected", song.write_protected, true);
    set_button_active("song_rename", true);
    set_button_active("song_delete", true);
    set_button_active("song_go_locate", true);
    set_button_active("song_edit_locate", true);
    set_button_active("song_edit_track_slip", true);
    populate_locate_points(&song.locate_points);
    populate_track_slips(song);
    update_locate_controls();
    let wamples = song.locate_point_wamples.last().copied().unwrap_or(0);
    recorder::set_song_with_locate_points(
        &song.name,
        song.sample_rate,
        wamples,
        song_index as u32,
        song.logical_channels,
        song.write_protected,
        &song.locate_point_wamples,
    );
    refresh_copy_source();
    refresh_hd24_to_hd24_sources();
    update_snapshot();
}

fn clear_song_info() {
    for id in [
        "song_tracks",
        "song_duration",
        "song_sample_rate",
        "song_bit_depth",
        "song_messages",
    ] {
        set_output_state(id, "", false);
    }
    set_check_button("song_write_protected", false, false);
    set_button_active("song_rename", false);
    set_button_active("song_delete", false);
    set_button_active("song_go_locate", false);
    set_button_active("song_edit_locate", false);
    for id in [
        "song_edit_track_slip",
        "song_track_slip_minus",
        "song_track_slip_reset",
        "song_track_slip_plus",
    ] {
        set_button_active(id, false);
    }
    if let Some(mut choice) = app::widget_from_id::<menu::Choice>("song_locate_points") {
        choice.clear();
        choice.deactivate();
    }
    if let Some(mut choice) = app::widget_from_id::<menu::Choice>("song_track_slip") {
        choice.clear();
        choice.deactivate();
    }
    recorder::clear_song();
    refresh_copy_source();
    refresh_hd24_to_hd24_sources();
}

fn populate_locate_points(labels: &[String]) {
    let Some(mut choice) = app::widget_from_id::<menu::Choice>("song_locate_points") else {
        return;
    };
    choice.clear();
    for label in labels {
        choice.add_choice(label);
    }
    if labels.is_empty() {
        choice.deactivate();
        return;
    }
    choice.activate();
    choice.set_value(0);
}

fn set_output_state(id: &str, value: &str, active: bool) {
    let Some(mut widget) = app::widget_from_id::<output::Output>(id) else {
        return;
    };
    widget.set_value(value);
    if active {
        widget.activate();
    } else {
        widget.deactivate();
    }
}

fn set_check_button(id: &str, value: bool, active: bool) {
    let Some(mut widget) = app::widget_from_id::<button::CheckButton>(id) else {
        return;
    };
    widget.set_checked(value);
    if active {
        widget.activate();
    }
    if !active {
        widget.deactivate();
    }
}

fn set_check_value(id: &str, value: bool) {
    if let Some(widget) = app::widget_from_id::<button::CheckButton>(id) {
        widget.set_checked(value);
    }
}

fn apply_transfer_command(command: Command) {
    match command {
        Command::TransferImage(path, volume, project) => set_transfer_image(path, volume, project),
        Command::TransferSong(name, rate, tracks) => set_transfer_song(name, rate, tracks),
        Command::TransferCopies(copies) => set_transfer_copies(copies),
        Command::TransferList(path) => load_transfer_list(path),
        Command::TransferOverwrite(overwrite) => set_transfer_overwrite(overwrite),
        Command::TransferRun => run_transfer(),
        Command::TransferClear => clear_transfer(),
        Command::TransferCancel => cancel_active_transfer(),
        _ => {}
    }
}

fn send_command(command: Command) {
    let (sender, _) = app::channel::<Command>();
    sender.send(command);
}

fn apply_command(command: Command) {
    match command {
        Command::DriveSafety(enabled) => {
            fluid_setup::set_drive_safety(enabled);
            recorder::refresh_write_availability();
            update_snapshot();
        }
        Command::SelectTab(tab) => select_tab(tab),
        Command::SelectProject(index) => select_project(index),
        Command::SelectSong(index) => select_song(index),
        Command::LengthenSong(wamples, silence_new) => lengthen_song(wamples, silence_new),
        Command::SaveImage(path, overwrite) => save_image(&path, overwrite),
        Command::FormatImage(path, volume, project) => {
            format_selected_image(&path, &volume, &project)
        }
        Command::SaveHeader(path, overwrite) => save_header(&path, overwrite),
        Command::LoadHeader(path) => {
            let _ = load_header(&path);
        }
        Command::RecoverSong(wamples) => recover_song(wamples),
        Command::Orphans => orphans(),
        Command::RecoverOrphans => recover_orphans(),
        Command::CopyToPc(directory, overwrite) => {
            set_input("copy_project_dir", &directory.to_string_lossy());
            let Ok(options) = copy_options_from_widgets() else {
                set_output("status_message", "Invalid Copy to PC settings");
                return;
            };
            let Some(catalog) = stored_catalog() else {
                set_output("status_message", "No drive selected");
                return;
            };
            copy_to_pc_run(&catalog.path, &options, overwrite);
        }
        Command::ToHd24File(track, path) => set_to_hd24_file(track, &path),
        Command::ToHd24Action(track, action) => set_to_hd24_action(track, action),
        Command::ToHd24Transfer => copy_to_hd24_ui(),
        command @ (Command::TransferImage(..)
        | Command::TransferSong(..)
        | Command::TransferCopies(..)
        | Command::TransferList(..)
        | Command::TransferOverwrite(..)
        | Command::TransferRun
        | Command::TransferClear
        | Command::TransferCancel) => apply_transfer_command(command),
        Command::CopyTracks(selection) => set_copy_tracks(&selection),
        Command::CopyFormat(requested) => {
            if let Some(index) = CopyFormat::ALL
                .iter()
                .position(|format| *format == requested)
                && let Some(mut choice) = app::widget_from_id::<menu::Choice>("copy_format")
            {
                choice.set_value(index as i32);
            }
            update_snapshot();
        }
        Command::CopyRate(rate) => {
            let checked = rate.is_some();
            if let Some(mut widget) = app::widget_from_id::<button::CheckButton>("copy_custom_rate")
            {
                widget.set_value(checked);
            }
            if let Some(rate) = rate {
                set_input("copy_sample_rate", &rate.to_string());
                if let Some(mut choice) = app::widget_from_id::<menu::Choice>("copy_ratechoice") {
                    if let Some(index) = RATE_CHOICES.iter().position(|value| *value == rate) {
                        choice.set_value(index as i32);
                    } else {
                        choice.set_value(RATE_CHOICES.len() as i32);
                    }
                }
            }
            refresh_copy_rate_state();
        }
        Command::CopyRange(range) => {
            let Some((from, to)) = range else {
                if let Some(mut widget) = app::widget_from_id::<menu::Choice>("copy_from") {
                    widget.deactivate();
                }
                if let Some(mut widget) = app::widget_from_id::<menu::Choice>("copy_to") {
                    widget.deactivate();
                }
                return;
            };
            let points = stored_catalog().and_then(|catalog| {
                let project_index = choice_value("project_name").max(0) as usize;
                let song_value = choice_value("song_name");
                if song_value <= 0 {
                    return None;
                }
                catalog
                    .projects
                    .get(project_index)
                    .and_then(|project| project.songs.get((song_value - 1) as usize))
                    .map(copy_range_points)
            });
            let Some(points) = points else {
                return;
            };
            let nearest = |wample: u32| {
                points
                    .iter()
                    .enumerate()
                    .min_by_key(|item| item.1.1.abs_diff(wample))
                    .map_or(0, |(index, _)| index)
            };
            if let Some(mut widget) = app::widget_from_id::<menu::Choice>("copy_from") {
                widget.set_value(nearest(from) as i32);
            }
            if let Some(mut widget) = app::widget_from_id::<menu::Choice>("copy_to") {
                widget.set_value(nearest(to) as i32);
            }
        }
        Command::CopySplit(bytes) => set_copy_split(bytes),
        Command::CopyMix(selection) => set_copy_mix(selection),
        Command::TrackSlip(track, samples) => set_track_slip(track, samples),
        Command::Recorder(command) => apply_recorder_command(command),
        Command::Mixer(command) => apply_mixer_command(command),
        Command::State => {}
        Command::Quit => request_quit(),
    }
}

fn apply_input_monitoring(setter: fn(bool), enabled: bool) {
    setter(enabled);
    playback_sync_recorder();
}

fn apply_loop_enabled(enabled: bool) {
    let state = recorder::state();
    if enabled && state.loop_start >= state.loop_end {
        fluid_setup::lcd_show_loop_range_error();
        recorder::set_loop_enabled(false);
        return;
    }
    recorder::set_loop_enabled(enabled);
}

fn apply_auto_rec_enabled(enabled: bool) {
    let state = recorder::state();
    if enabled && state.punch_in_wample > state.punch_out_wample {
        fluid_setup::lcd_show_punch_range_error();
        fluid_setup::force_visual_button("recorder_visual_auto_rec", false);
        recorder::set_auto_rec(false);
        return;
    }
    recorder::set_auto_rec(enabled);
}

fn apply_recorder_command(command: RecorderCommand) {
    match command {
        RecorderCommand::Play => playback_start(),
        RecorderCommand::Pause => {
            recorder::pause();
            playback_pause();
        }
        RecorderCommand::Stop => {
            recorder::set_held_button(recorder::HeldButton::None);
            recorder::stop();
            let _ = playback_stop();
        }
        RecorderCommand::StopLatch => {
            recorder::stop();
            let _ = playback_stop();
            recorder::set_held_button(recorder::HeldButton::Stop);
        }
        RecorderCommand::Seek(wample) => {
            recorder::seek(wample);
            playback_seek(wample);
        }
        RecorderCommand::Loop(enabled) => {
            apply_loop_enabled(enabled);
            playback_sync_recorder();
        }
        RecorderCommand::LoopToggle => {
            let enabled = !recorder::loop_enabled();
            apply_loop_enabled(enabled);
            playback_sync_recorder();
        }
        RecorderCommand::Rewind => {
            recorder::rewind();
            playback_seek(recorder::position_wample());
        }
        RecorderCommand::FastForward => {
            recorder::fast_forward();
            playback_seek(recorder::position_wample());
        }
        RecorderCommand::SetLocate(action) => match action {
            control::SetLocateAction::Hold => recorder::set_locate_mode(true),
            control::SetLocateAction::ClickRelease => recorder::set_locate_click_release(),
            control::SetLocateAction::Off => recorder::set_locate_mode(false),
        },
        RecorderCommand::Locate(point) => apply_recorder_locate_point(point),
        RecorderCommand::Arm(track, armed) => {
            if let Err(error) = recorder::set_arm(track as usize - 1, armed) {
                set_output("status_message", &format!("Cannot arm track: {error}"));
            }
            playback_sync_recorder();
        }
        RecorderCommand::ArmToggle(track) => {
            if let Err(error) = recorder::toggle_arm(track as usize - 1) {
                set_output("status_message", &format!("Cannot arm track: {error}"));
            }
            playback_sync_recorder();
        }
        RecorderCommand::ArmAll(armed) => {
            recorder::set_all_armed(armed);
            playback_sync_recorder();
        }
        RecorderCommand::ArmRange(start, end, armed) => {
            recorder::set_arm_range(start as usize - 1, end as usize - 1, armed);
            playback_sync_recorder();
        }
        RecorderCommand::Jog(delta) => {
            recorder::jog(delta);
            playback_seek(recorder::position_wample());
        }
        RecorderCommand::ScrubStart(direction) => playback_scrub_start(direction),
        RecorderCommand::ScrubStop => playback_scrub_stop(),
        RecorderCommand::AutoInput(enabled) => {
            apply_input_monitoring(recorder::set_auto_input, enabled)
        }
        RecorderCommand::AutoRec(enabled) => {
            apply_auto_rec_enabled(enabled);
            playback_sync_recorder();
        }
        RecorderCommand::AllInput(enabled) => {
            apply_input_monitoring(recorder::set_all_input, enabled)
        }
        RecorderCommand::Record(enabled) => {
            if let Err(error) = recorder::set_record(enabled) {
                set_output("status_message", &format!("Cannot arm recording: {error}"));
            }
            playback_sync_recorder();
        }
        RecorderCommand::Rehearse(enabled) => {
            recorder::set_rehearsal(enabled);
            playback_sync_recorder();
        }
        RecorderCommand::RehearseToggle => {
            let enabled = !recorder::rehearsal();
            recorder::set_rehearsal(enabled);
            playback_sync_recorder();
        }
        RecorderCommand::Punch(enabled) => {
            recorder::set_punch_enabled(enabled);
            playback_sync_recorder();
        }
        RecorderCommand::Route(routing) => {
            recorder::set_routing(routing);
            playback_sync_recorder();
        }
        RecorderCommand::PeakMode => fluid_setup::lcd_show_peak_mode(recorder::cycle_peak_mode()),
        RecorderCommand::PeakClear => {
            recorder::clear_peaks();
        }
        RecorderCommand::TrackSelectToggle(track) => {
            if let Err(error) = recorder::toggle_track_selected(track as usize - 1) {
                set_output("status_message", &format!("Cannot select track: {error}"));
            }
            refresh_edit_menu();
        }
        RecorderCommand::Preview(directory) => render_preview(&directory),
        RecorderCommand::LedTest(visible) => fluid_setup::set_all_recorder_leds(visible),
    }
    update_snapshot();
}

fn apply_recorder_locate_point(point: RecorderLocatePoint) {
    let index = point.index();
    if !recorder::set_locate_mode_active() {
        if let Some(wample) = recorder::locate_point(index) {
            recorder::seek(wample);
            playback_seek(wample);
        }
        return;
    }

    let position = recorder::position_wample();
    recorder::set_locate_mode(false);
    let Some((catalog, project_index, song_index, song)) = selected_song("set locate point") else {
        return;
    };
    if song.write_protected {
        dialog::alert_default("The selected song is write protected.");
        return;
    }
    if let Err(error) = set_song_locate_with_undo_stack(
        &catalog.path,
        project_index + 1,
        song_index,
        index,
        position,
    ) {
        dialog::alert_default(&format!("Cannot set locate point: {error}"));
        return;
    }
    recorder::set_locate_point(index, position);
    match point {
        RecorderLocatePoint::LoopStart => {
            recorder::set_loop_start(position);
            playback_sync_recorder();
        }
        RecorderLocatePoint::LoopEnd => {
            recorder::set_loop_end(position);
            playback_sync_recorder();
        }
        RecorderLocatePoint::PunchIn => {
            recorder::set_punch_in(position);
            playback_sync_recorder();
        }
        RecorderLocatePoint::PunchOut => {
            if !recorder::set_punch_out(position) {
                set_output("status_message", "Punch-out must be after punch-in");
            }
            playback_sync_recorder();
        }
    }
}

fn apply_mixer_command(command: MixerCommand) {
    let track = |value: u32| value as usize - 1;
    let mix = |result: Result<(), hd24_rust::MixError>| result.map_err(|error| error.to_string());
    let result = match command {
        MixerCommand::Select(value) => mix(mixer::select_channel(track(value))),
        MixerCommand::Fader(value, fader) => mix(mixer::set_fader(track(value), fader)),
        MixerCommand::Pan(value, pan) => mix(mixer::set_pan(track(value), pan)),
        MixerCommand::Mute(value, mute) => mix(mixer::set_mute(track(value), mute)),
        MixerCommand::Solo(value, solo) => mix(mixer::set_solo(track(value), solo)),
        MixerCommand::Bypass(value, bypass) => mix(mixer::set_channel_bypass(track(value), bypass)),
        MixerCommand::Load(path) => mixer::load(&path),
        MixerCommand::Save(path) => mixer::save(&path),
    };
    if let Err(error) = result {
        set_output("status_message", &format!("Mixer command failed: {error}"));
    }
    playback_update_mixer();
    update_snapshot();
}

fn select_tab(tab: Tab) {
    let Some(mut tabs) = app::widget_from_id::<group::Tabs>("main_tabs") else {
        return;
    };
    let Some(child) = tabs.child(tab.index() as i32) else {
        return;
    };
    let Some(group) = child.as_group() else {
        return;
    };
    let _ = tabs.set_value(&group);
    app::redraw();
    update_snapshot();
}

fn select_project(index: usize) {
    if !commit_pending_undo_changes_on_selection() {
        if let Some(catalog) = stored_catalog() {
            populate_project_choice(&catalog);
        }
        refresh_song_choice();
        return;
    }
    let Some(mut choice) = app::widget_from_id::<menu::Choice>("project_name") else {
        return;
    };
    choice.set_value(index.saturating_sub(1) as i32);
    persist_project_selection();
    refresh_song_choice();
}

fn select_song(index: usize) {
    if !commit_pending_undo_changes_on_selection() {
        refresh_song_choice();
        return;
    }
    let Some(mut choice) = app::widget_from_id::<menu::Choice>("song_name") else {
        return;
    };
    choice.set_value(index as i32);
    persist_song_selection();
    refresh_song_info();
}

fn update_snapshot() {
    update_track_slip_controls();
    store_snapshot(snapshot_from_widgets());
}

fn snapshot_from_widgets() -> Snapshot {
    let run = transfer_run_state().clone();
    let Some(catalog) = stored_catalog() else {
        return Snapshot {
            copy_format: selected_copy_format(),
            drive_write_enabled: settings::drive_write_enabled(),
            transfer_running: run.running,
            transfer_percent: run.percent,
            transfer_cancelled: run.cancelled,
            ..Snapshot::default()
        }
        .with_transfer(&transfer_settings());
    };
    let (tab, tab_visible) =
        match app::widget_from_id::<group::Tabs>("main_tabs").and_then(|tabs| tabs.value()) {
            Some(group) => (group.label(), group.visible()),
            None => (String::new(), false),
        };
    let project_index = choice_value_opt("project_name");
    let song_index = choice_value_opt("song_name");
    let song_count = project_index
        .and_then(|index| catalog.projects.get(index))
        .map_or(0, |project| project.songs.len());
    let track_slips = match (project_index, song_index) {
        (Some(project), Some(song)) => song
            .checked_sub(1)
            .and_then(|index| {
                catalog
                    .projects
                    .get(project)
                    .and_then(|project| project.songs.get(index))
            })
            .map_or_else(Vec::new, |entry| {
                effective_track_slips(&catalog.path, project + 1, song, &entry.track_slips)
            }),
        _ => Vec::new(),
    };
    let (audio_backend, audio_running) = playback_status();
    let recorder_state = recorder::state();
    let input_routing = recorder_state.input_routing.as_str().to_owned();
    Snapshot {
        tab,
        tab_visible,
        project: project_index.map(|index| index + 1),
        song: song_index,
        project_count: catalog.projects.len(),
        song_count,
        track_slips,
        transport: recorder::transport_label(),
        position_wample: recorder::position_wample(),
        loop_enabled: recorder::loop_enabled(),
        set_locate: recorder::set_locate_mode_active(),
        auto_input: recorder::auto_input(),
        auto_rec: recorder::auto_rec(),
        auto_play: recorder_state.auto_play,
        auto_return: recorder_state.auto_return,
        all_input: recorder::all_input(),
        record_ready: recorder_state.record_ready,
        recording: recorder_state.recording,
        rehearse: recorder_state.rehearsal,
        punch_enabled: recorder_state.punch_enabled,
        punch_in_wample: recorder_state.punch_in_wample,
        punch_out_wample: recorder_state.punch_out_wample,
        input_routing,
        armed_tracks: recorder_state
            .armed
            .iter()
            .take(recorder_state.logical_channels)
            .copied()
            .collect(),
        capture_rate: recorder_state.capture_rate(),
        rate_mismatch: recorder_state.rate_mismatch(),
        drive_bytes_per_second: recorder_state.drive_bytes_per_second(),
        capture_bytes_per_second: recorder_state.capture_bytes_per_second(),
        drive_speed_ok: recorder_state.drive_speed_ok(),
        drive_max_stall_ms: u64::try_from(recorder_state.drive_max_stall().as_millis())
            .unwrap_or(u64::MAX),
        peak_mode: recorder::peak_mode(),
        peak_track_mode: recorder::peak_track_mode(0),
        selected_channel: mixer::selected_channel(),
        mixer_bypass: mixer::global_bypass(),
        master_fader: mixer::master_fader().to_string(),
        status_message: output_value("status_message"),
        drive_write_enabled: settings::drive_write_enabled(),
        audio_backend,
        audio_running,
        copy_format: selected_copy_format(),
        transfer_running: run.running,
        transfer_percent: run.percent,
        transfer_cancelled: run.cancelled,
        ..Snapshot::default()
    }
    .with_transfer(&transfer_settings())
}

fn store_snapshot(snapshot: Snapshot) {
    let store = CURRENT_SNAPSHOT.get_or_init(|| Mutex::new(Snapshot::default()));
    if let Ok(mut guard) = store.lock() {
        *guard = snapshot;
    }
}

fn current_snapshot() -> Snapshot {
    let store = CURRENT_SNAPSHOT.get_or_init(|| Mutex::new(Snapshot::default()));
    match store.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => Snapshot::default(),
    }
}

fn refresh_free_space() {
    let Some(catalog) = stored_catalog() else {
        return;
    };
    let rate_index = choice_value("drive_rate").max(0) as usize;
    let tracks_index = choice_value("drive_tracks").max(0) as usize;
    let rate = RATE_CHOICES.get(rate_index).copied().unwrap_or(48_000);
    let tracks = TRACK_CHOICES.get(tracks_index).copied().unwrap_or(24);
    set_output("drive_free_space", &catalog.free_space_string(rate, tracks));
}

fn set_drive_name(value: &str) {
    let Some(mut choice) = app::widget_from_id::<menu::Choice>("drive_name") else {
        return;
    };
    choice.clear();
    choice.add_choice(value);
    choice.set_value(0);
}

fn set_button_active(id: &str, active: bool) {
    let Some(mut widget) = app::widget_from_id::<button::Button>(id) else {
        return;
    };
    if active {
        widget.activate();
    } else {
        widget.deactivate();
    }
}

fn set_output(id: &str, value: &str) {
    if let Some(mut widget) = app::widget_from_id::<output::Output>(id) {
        widget.set_value(value);
    }
}

fn output_value(id: &str) -> String {
    app::widget_from_id::<output::Output>(id).map_or_else(String::new, |widget| widget.value())
}

fn set_catalog_text(value: &str) {
    let Some(mut display) = app::widget_from_id::<text::TextDisplay>("drive_catalog") else {
        return;
    };
    let mut buffer = text::TextBuffer::default();
    buffer.set_text(value);
    display.set_buffer(Some(buffer));
}

fn set_choice_value(id: &str, value: i32) {
    if let Some(mut choice) = app::widget_from_id::<menu::Choice>(id) {
        choice.set_value(value);
    }
}

fn choice_value(id: &str) -> i32 {
    choice_value_opt(id).map_or(0, |value| value as i32)
}

fn choice_value_opt(id: &str) -> Option<usize> {
    let value = app::widget_from_id::<menu::Choice>(id)?.value();
    (value >= 0).then_some(value as usize)
}

fn drive_set() -> MutexGuard<'static, DriveSet> {
    let mutex = CURRENT_DRIVES.get_or_init(|| Mutex::new(DriveSet::default()));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn undo_state() -> MutexGuard<'static, Option<GuiUndoState>> {
    let mutex = UNDO_STATE.get_or_init(|| Mutex::new(None));
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn ensure_undo_stack(path: &Path) -> Result<(), String> {
    let mut state = undo_state();
    let existing = if state.as_ref().is_some_and(|entry| entry.path == path) {
        state.take().map(|entry| entry.stack)
    } else {
        None
    };
    let stack = match existing {
        Some(stack) => hd24_rust::reopen_undo_stack(path, OpenMode::ReadWrite, stack),
        None => open_undo_stack(path, OpenMode::ReadWrite),
    }
    .map_err(|error| error.to_string())?;
    *state = Some(GuiUndoState {
        path: path.to_path_buf(),
        stack,
    });
    Ok(())
}

fn push_edit_undo_layer(path: &Path, label: &str) -> Result<(), String> {
    let mut state = undo_state();
    let Some(entry) = state.as_mut() else {
        return Err("Cannot prepare undo".to_owned());
    };
    entry
        .stack
        .push_new_undo_layer(path, label)
        .map_err(|error| error.to_string())
}

fn active_drive() -> Option<usize> {
    drive_set().active
}

fn set_active_drive(index: Option<usize>) {
    let index = index.filter(|index| *index < DRIVE_COUNT);
    drive_set().active = index;
}

fn drive_source(index: usize) -> Option<DriveSource> {
    if index >= DRIVE_COUNT {
        return None;
    }
    drive_set().sources.get(index).cloned().flatten()
}

fn set_drive_source(index: usize, source: Option<DriveSource>) {
    if index >= DRIVE_COUNT {
        return;
    }
    if let Some(slot) = drive_set().sources.get_mut(index) {
        *slot = source;
    }
}

fn persist_mounted_source(index: usize, catalog: &DriveCatalog) {
    if index >= DRIVE_COUNT || catalog.path.as_os_str().is_empty() {
        return;
    }
    set_drive_source(index, Some(DriveSource::from_catalog(catalog)));
    set_active_drive(Some(index));
    settings::remember_drive_source(index, &catalog.path);
    settings::remember_last_active_drive(settings::LastActiveDrive::Drive(index));
    settings::remember_image(&catalog.path);
}

fn mount_catalog(index: usize, catalog: &DriveCatalog) {
    persist_mounted_source(index, catalog);
    update_widgets(catalog);
}

fn drive_mounted() -> bool {
    stored_catalog().is_some_and(|catalog| !catalog.path.as_os_str().is_empty())
}

fn refresh_drive_buttons() {
    let active = active_drive();
    for index in 0..DRIVE_COUNT {
        let id = format!("drive{}button", index + 1);
        if let Some(mut button) = app::widget_from_id::<button::LightButton>(&id) {
            button.set_value(active == Some(index));
        }
    }
}

fn drive_button_clicked(index: usize) {
    if active_drive() == Some(index) {
        deselect_drive();
        return;
    }
    select_drive(index);
}

#[cfg(unix)]
extern "C" fn on_sigint(_: i32) {
    QUIT_REQUESTED.store(true, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(unix)]
fn install_sigint_handler() {
    unsafe extern "C" {
        fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    }
    unsafe {
        let _ = signal(2, on_sigint);
        let _ = signal(15, on_sigint);
    }
}

#[cfg(not(unix))]
fn install_sigint_handler() {}

fn poll_quit_request(_handle: app::TimeoutHandle) {
    if QUIT_REQUESTED.swap(false, std::sync::atomic::Ordering::Relaxed) {
        request_quit();
    }
    app::add_timeout3(0.1, poll_quit_request);
}

fn select_drive(index: usize) {
    if index >= DRIVE_COUNT {
        return;
    }
    if !pending_undo_prompt("changing drives") {
        refresh_drive_buttons();
        return;
    }
    let _ = playback_stop();
    recorder::stop();
    recorder::clear_track_selection();
    set_active_drive(Some(index));
    settings::remember_last_active_drive(settings::LastActiveDrive::Drive(index));
    let Some(source) = drive_source(index) else {
        update_widgets(&DriveCatalog::empty());
        return;
    };
    let options = source.open_options();
    match DriveCatalog::open_with_options(&source.path, options.clone()) {
        Ok(catalog) => {
            mount_catalog(index, &catalog);
            refresh_mount_speed(&catalog, &options);
        }
        Err(error) => {
            update_widgets(&DriveCatalog::empty());
            set_output(
                "status_message",
                &format!("Cannot open {}: {error}", source.path.display()),
            );
        }
    }
}

fn deselect_drive() {
    let Some(index) = active_drive() else {
        return;
    };
    let label = dismount_label(index);
    report_dismount_progress(&label, 0);
    if !commit_pending_undo_changes_on_unmount(&label) {
        report_dismount_ready();
        refresh_drive_buttons();
        return;
    }
    report_dismount_progress(&label, 100);
    let _ = playback_stop();
    recorder::stop();
    recorder::clear_track_selection();
    set_active_drive(None);
    settings::remember_last_active_drive(settings::LastActiveDrive::None);
    update_widgets(&DriveCatalog::empty());
    report_dismount_ready();
}

fn store_catalog(catalog: DriveCatalog) {
    let store = CURRENT_CATALOG.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = store.lock() {
        *guard = Some(catalog);
    }
}

fn stored_catalog() -> Option<DriveCatalog> {
    let store = CURRENT_CATALOG.get_or_init(|| Mutex::new(None));
    match store.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => None,
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    device: Option<PathBuf>,
    control_socket: Option<PathBuf>,
    audio_backend: Option<AudioBackendKind>,
    force: bool,
    header: Option<PathBuf>,
    help: bool,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = args.peekable();
    while let Some(argument) = args.next() {
        if argument == "-h" || argument == "--help" {
            options.help = true;
            continue;
        }
        if argument == "--force" {
            options.force = true;
            continue;
        }
        if let Some(rest) = argument.strip_prefix("--header=") {
            options.header = Some(PathBuf::from(rest));
            continue;
        }
        if argument == "--header" {
            let value = args.next().ok_or("--header requires a path")?;
            options.header = Some(PathBuf::from(value));
            continue;
        }
        if let Some(rest) = argument.strip_prefix("--dev=") {
            options.device = Some(PathBuf::from(rest));
            continue;
        }
        if argument == "--dev" {
            let value = args.next().ok_or("--dev requires a path")?;
            options.device = Some(PathBuf::from(value));
            continue;
        }
        if let Some(rest) = argument.strip_prefix("--audio-backend=") {
            options.audio_backend =
                Some(parse_audio_backend(rest).map_err(|error| format!("{error}\n{USAGE}"))?);
            continue;
        }
        if argument == "--audio-backend" {
            let value = args.next().ok_or("--audio-backend requires a value")?;
            options.audio_backend =
                Some(parse_audio_backend(&value).map_err(|error| format!("{error}\n{USAGE}"))?);
            continue;
        }
        if let Some(rest) = argument.strip_prefix("--control-socket=") {
            options.control_socket = Some(PathBuf::from(rest));
            continue;
        }
        if argument == "--control-socket" {
            let value = args.next().ok_or("--control-socket requires a path")?;
            options.control_socket = Some(PathBuf::from(value));
            continue;
        }
        if argument.starts_with('-') {
            return Err(format!("Invalid argument: {argument}\n{USAGE}"));
        }
        if options.device.is_some() {
            return Err(format!("Multiple devices specified: {argument}\n{USAGE}"));
        }
        options.device = Some(PathBuf::from(argument));
    }
    Ok(options)
}

// The control socket parser is Unix-only; on other platforms many of its
// types are only reached through the (stubbed) socket API.
#[cfg_attr(not(unix), allow(dead_code))]
#[path = "hd24connect/control.rs"]
mod control;
#[path = "hd24connect/fluid_setup.rs"]
mod fluid_setup;
#[path = "hd24connect/fluid_ui.rs"]
mod fluid_ui;
#[path = "hd24connect/freespace.rs"]
mod freespace;
#[path = "hd24connect/icon.rs"]
mod icon;
#[path = "hd24connect/locate_edit.rs"]
mod locate_edit;
#[path = "hd24connect/mixer.rs"]
mod mixer;
#[path = "hd24connect/new_song.rs"]
mod new_song;
#[path = "hd24connect/options_dialog.rs"]
mod options_dialog;
#[path = "hd24connect/recorder.rs"]
mod recorder;
#[path = "hd24connect/settings.rs"]
mod settings;
#[cfg(test)]
#[path = "hd24connect/tests.rs"]
mod tests;
#[path = "hd24connect/track_slip_edit.rs"]
mod track_slip_edit;
