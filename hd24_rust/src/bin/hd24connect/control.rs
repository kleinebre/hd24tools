#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::thread;

#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};

use hd24_rust::{CopyFormat, InputRoutingPreset, ScrubDirection};

/// Top-level tabs exposed by the UI control API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Drive,
    ProjectSong,
    Recorder,
    Mixer,
    CopyToPc,
    CopyToHd24,
    Hd24ToHd24,
}

impl Tab {
    /// Tab index in FLTK tab order.
    pub fn index(self) -> usize {
        match self {
            Self::Drive => 0,
            Self::ProjectSong => 1,
            Self::Recorder => 2,
            Self::Mixer => 3,
            Self::CopyToPc => 4,
            Self::CopyToHd24 => 5,
            Self::Hd24ToHd24 => 6,
        }
    }

    /// Parse a user-facing tab name.
    pub fn from_name(value: &str) -> Option<Self> {
        let normalized = normalize(value);
        match normalized.as_str() {
            "drive" => Some(Self::Drive),
            "project" | "projectsong" | "song" | "projectsongs" => Some(Self::ProjectSong),
            "recorder" => Some(Self::Recorder),
            "mixer" => Some(Self::Mixer),
            "copy" | "copytopc" => Some(Self::CopyToPc),
            "copytohd24" | "tohd24" | "hd24" => Some(Self::CopyToHd24),
            "hd24tohd24" | "copyhd24tohd24" => Some(Self::Hd24ToHd24),
            _ => None,
        }
    }
}

/// Track selection requested by the Copy to PC controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackSelection {
    All,
    None,
    Invert,
    List(Vec<u32>),
}

/// Mixdown sources requested by the Copy to PC controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixdownSelection {
    None,
    Left,
    Right,
    Both,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PeakMode {
    #[default]
    NoHold,
    Momentary,
    Continuous,
}

impl PeakMode {
    pub fn next(self) -> Self {
        match self {
            Self::NoHold => Self::Momentary,
            Self::Momentary => Self::Continuous,
            Self::Continuous => Self::NoHold,
        }
    }

    pub fn index(self) -> u32 {
        match self {
            Self::NoHold => 0,
            Self::Momentary => 1,
            Self::Continuous => 2,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::NoHold => "no-hold",
            Self::Momentary => "momentary",
            Self::Continuous => "continuous",
        }
    }
}

/// Set-locate gesture kind for socket/GUI control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetLocateAction {
    /// Hold/latch set-locate mode (right-click equivalent).
    Hold,
    /// Momentary click-and-release (left-click equivalent).
    ClickRelease,
    /// Explicitly clear held/latched mode.
    Off,
}

impl SetLocateAction {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "hold" => Some(Self::Hold),
            "click-release" | "click_and_release" | "click" => Some(Self::ClickRelease),
            "off" | "release" => Some(Self::Off),
            // Backward-compatible aliases.
            "on" | "true" | "1" => Some(Self::Hold),
            "false" | "0" => Some(Self::Off),
            _ => None,
        }
    }
}

/// Locate buttons whose function is toggled by `SET LOC`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecorderLocatePoint {
    /// Loop-start marker (`LOCATEPOS_LOOPSTART` in C++).
    LoopStart,
    /// Loop-end marker (`LOCATEPOS_LOOPEND` in C++).
    LoopEnd,
    /// Punch-in marker (`LOCATEPOS_PUNCHIN` in C++).
    PunchIn,
    /// Punch-out marker (`LOCATEPOS_PUNCHOUT` in C++).
    PunchOut,
}

impl RecorderLocatePoint {
    /// Index into the HD24 locate-point table.
    pub fn index(self) -> usize {
        match self {
            Self::LoopStart => hd24_rust::LOCATE_LOOP_START,
            Self::LoopEnd => hd24_rust::LOCATE_LOOP_END,
            Self::PunchIn => hd24_rust::LOCATE_PUNCH_IN,
            Self::PunchOut => hd24_rust::LOCATE_PUNCH_OUT,
        }
    }
}

/// Transport and track commands for the Recorder tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecorderCommand {
    /// Start playback.
    Play,
    /// Pause playback.
    Pause,
    /// Stop playback.
    Stop,
    /// Stop playback and latch STOP for stop+REW/FFWD scrubbing.
    StopLatch,
    /// Move the playhead to a wample offset.
    Seek(u32),
    /// Enable or disable looping.
    Loop(bool),
    /// Toggle the current loop state (used by the momentary AUTO LOOP button).
    LoopToggle,
    /// Rewind by five seconds of wamples.
    Rewind,
    /// Fast-forward by five seconds of wamples.
    FastForward,
    /// Set-locate gesture (hold/click-and-release).
    SetLocate(SetLocateAction),
    /// Set or seek one locate point, depending on set-locate mode.
    Locate(RecorderLocatePoint),
    /// Set a one-based track's record-arm flag.
    Arm(u32, bool),
    ArmToggle(u32),
    ArmAll(bool),
    ArmRange(u32, u32, bool),
    Jog(i32),
    /// Begin a stop+REW/FFWD scrub in the given direction.
    ScrubStart(ScrubDirection),
    /// End a stop+REW/FFWD scrub.
    ScrubStop,
    AutoInput(bool),
    AutoRec(bool),
    AllInput(bool),
    Record(bool),
    Rehearse(bool),
    /// Toggle the current rehearsal state (used by the momentary REHEARSE button).
    RehearseToggle,
    Punch(bool),
    Route(InputRoutingPreset),
    /// Cycle the Recorder peak-hold mode.
    PeakMode,
    /// Reset held Recorder peaks.
    PeakClear,
    /// Toggle one track meter selection.
    TrackSelectToggle(u32),
    /// Show or hide every recorder LED for visual testing.
    LedTest(bool),
    /// Render a short stereo preview WAV into a directory.
    Preview(PathBuf),
}

/// Channel and settings commands for the Mixer tab.
#[derive(Debug, Clone, PartialEq)]
pub enum MixerCommand {
    /// Select a one-based channel.
    Select(u32),
    /// Set a channel fader.
    Fader(u32, f32),
    /// Set a channel pan.
    Pan(u32, f32),
    /// Set a channel mute flag.
    Mute(u32, bool),
    /// Set a channel solo flag.
    Solo(u32, bool),
    /// Set a channel bypass flag.
    Bypass(u32, bool),
    /// Load a `.mix` file.
    Load(PathBuf),
    /// Save a `.mix` file.
    Save(PathBuf),
}

/// Settings for the scripted Copy to HD24 transfer API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferSettings {
    /// Smart image to create for the transfer.
    pub image: Option<PathBuf>,
    /// Volume name written to the new image.
    pub volume_name: String,
    /// Project name written to the new image.
    pub project_name: String,
    /// Song name created in the new project.
    pub song_name: String,
    /// Sample rate required of every source WAV.
    pub sample_rate: u32,
    /// Number of tracks in the new song.
    pub logical_tracks: u32,
    /// Number of song copies to reserve room for.
    pub copies: u32,
    /// Path of the loaded track list.
    pub list: Option<PathBuf>,
    /// WAV paths loaded from the track list.
    pub sources: Vec<PathBuf>,
    /// Replace an existing image during the transfer.
    pub overwrite: bool,
}

impl Default for TransferSettings {
    fn default() -> Self {
        Self {
            image: None,
            volume_name: "Drive Name".to_owned(),
            project_name: "Proj Name".to_owned(),
            song_name: "Song Name".to_owned(),
            sample_rate: 48_000,
            logical_tracks: 24,
            copies: 4,
            list: None,
            sources: Vec::new(),
            overwrite: false,
        }
    }
}

/// Commands accepted by the UI control socket.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    DriveSafety(bool),
    SelectTab(Tab),
    SelectProject(usize),
    SelectSong(usize),
    LengthenSong(u32, bool),
    SaveImage(PathBuf, bool),
    FormatImage(PathBuf, String, String),
    SaveHeader(PathBuf, bool),
    LoadHeader(PathBuf),
    RecoverSong(u32),
    Orphans,
    RecoverOrphans,
    CopyToPc(PathBuf, bool),
    ToHd24File(u32, PathBuf),
    ToHd24Action(u32, u32),
    ToHd24Transfer,
    TransferImage(PathBuf, String, String),
    TransferSong(String, u32, u32),
    TransferCopies(u32),
    TransferList(PathBuf),
    TransferOverwrite(bool),
    TransferRun,
    TransferClear,
    TransferCancel,
    CopyTracks(TrackSelection),
    CopyFormat(CopyFormat),
    CopyRate(Option<u32>),
    CopyRange(Option<(u32, u32)>),
    CopySplit(Option<u64>),
    CopyMix(MixdownSelection),
    TrackSlip(usize, i32),
    Recorder(RecorderCommand),
    Mixer(MixerCommand),
    State,
    Quit,
}

/// Parse one line of the control protocol.
pub fn parse_command(line: &str) -> Result<Command, String> {
    let line = line.trim();
    if line.is_empty() {
        return Err("empty command".to_owned());
    }
    let (verb, argument) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let argument = argument.trim();
    match verb.to_ascii_lowercase().as_str() {
        "state" => Ok(Command::State),
        "quit" => Ok(Command::Quit),
        "drive-safety" => parse_bool(argument, "drive-safety").map(Command::DriveSafety),
        "orphans" => Ok(Command::Orphans),
        "recover-orphans" => Ok(Command::RecoverOrphans),
        "tab" => Tab::from_name(argument)
            .map(Command::SelectTab)
            .ok_or_else(|| format!("unknown tab: {argument}")),
        "project" => parse_index(argument).map(Command::SelectProject),
        "song" => parse_index(argument).map(Command::SelectSong),
        "lengthen" => parse_lengthen(argument)
            .map(|(wamples, silence)| Command::LengthenSong(wamples, silence)),
        "save-image" => parse_path_with_mode(argument)
            .map(|(path, overwrite)| Command::SaveImage(path, overwrite)),
        "format-image" => parse_format_image(argument)
            .map(|(path, volume, project)| Command::FormatImage(path, volume, project)),
        "save-header" => parse_path_with_mode(argument)
            .map(|(path, overwrite)| Command::SaveHeader(path, overwrite)),
        "load-header" => {
            if argument.is_empty() {
                Err("load-header requires a path".to_owned())
            } else {
                Ok(Command::LoadHeader(PathBuf::from(argument)))
            }
        }
        "recover" => argument
            .parse::<u32>()
            .map(Command::RecoverSong)
            .map_err(|_| format!("invalid recovery length: {argument}")),
        "copy" => parse_path_with_mode(argument)
            .map(|(path, overwrite)| Command::CopyToPc(path, overwrite)),
        "to-hd24-file" => {
            parse_track_path(argument).map(|(track, path)| Command::ToHd24File(track, path))
        }
        "to-hd24-action" => {
            parse_track_action(argument).map(|(track, action)| Command::ToHd24Action(track, action))
        }
        "to-hd24-transfer" => match argument.is_empty() {
            true => Ok(Command::ToHd24Transfer),
            false => Err(format!("invalid to-hd24-transfer arguments: {argument}")),
        },
        "transfer-image" => parse_transfer_image(argument)
            .map(|(path, volume, project)| Command::TransferImage(path, volume, project)),
        "transfer-song" => parse_transfer_song(argument)
            .map(|(name, rate, tracks)| Command::TransferSong(name, rate, tracks)),
        "transfer-copies" => parse_transfer_copies(argument).map(Command::TransferCopies),
        "transfer-list" => parse_path(argument, "transfer-list").map(Command::TransferList),
        "transfer-overwrite" => {
            parse_bool(argument, "transfer-overwrite").map(Command::TransferOverwrite)
        }
        "transfer-run" => match argument.is_empty() {
            true => Ok(Command::TransferRun),
            false => Err(format!("invalid transfer-run arguments: {argument}")),
        },
        "transfer-clear" => match argument.is_empty() {
            true => Ok(Command::TransferClear),
            false => Err(format!("invalid transfer-clear arguments: {argument}")),
        },
        "transfer-cancel" => match argument.is_empty() {
            true => Ok(Command::TransferCancel),
            false => Err(format!("invalid transfer-cancel arguments: {argument}")),
        },
        "copy-tracks" => parse_track_selection(argument).map(Command::CopyTracks),
        "copy-format" => CopyFormat::from_name(argument)
            .map(Command::CopyFormat)
            .ok_or_else(|| format!("invalid copy format: {argument}")),
        "copy-rate" => parse_copy_rate(argument).map(Command::CopyRate),
        "copy-range" => parse_copy_range(argument).map(Command::CopyRange),
        "copy-split" => parse_copy_split(argument).map(Command::CopySplit),
        "copy-mix" => parse_copy_mix(argument).map(Command::CopyMix),
        "track-slip" => parse_track_i32(argument, "track-slip")
            .map(|(track, samples)| Command::TrackSlip(track as usize, samples)),
        "play" | "rec-play" => Ok(Command::Recorder(RecorderCommand::Play)),
        "pause" | "rec-pause" => Ok(Command::Recorder(RecorderCommand::Pause)),
        "stop" | "rec-stop" => Ok(Command::Recorder(RecorderCommand::Stop)),
        "rec-seek" => {
            parse_wample(argument).map(|wample| Command::Recorder(RecorderCommand::Seek(wample)))
        }
        "rec-loop" => parse_bool(argument, "rec-loop")
            .map(|enabled| Command::Recorder(RecorderCommand::Loop(enabled))),
        "rec-rew" => match argument.is_empty() {
            true => Ok(Command::Recorder(RecorderCommand::Rewind)),
            false => Err(format!("invalid rec-rew arguments: {argument}")),
        },
        "rec-ffwd" => match argument.is_empty() {
            true => Ok(Command::Recorder(RecorderCommand::FastForward)),
            false => Err(format!("invalid rec-ffwd arguments: {argument}")),
        },
        "rec-setloc" => SetLocateAction::from_name(argument)
            .map(|action| Command::Recorder(RecorderCommand::SetLocate(action)))
            .ok_or_else(|| format!("invalid rec-setloc action: {argument}")),
        "rec-locate" => match argument {
            "loopstart" => Ok(Command::Recorder(RecorderCommand::Locate(
                RecorderLocatePoint::LoopStart,
            ))),
            "loopend" => Ok(Command::Recorder(RecorderCommand::Locate(
                RecorderLocatePoint::LoopEnd,
            ))),
            "punchin" => Ok(Command::Recorder(RecorderCommand::Locate(
                RecorderLocatePoint::PunchIn,
            ))),
            "punchout" => Ok(Command::Recorder(RecorderCommand::Locate(
                RecorderLocatePoint::PunchOut,
            ))),
            _ => Err(format!("invalid rec-locate point: {argument}")),
        },
        "rec-arm" => parse_track_bool(argument, "rec-arm")
            .map(|(track, enabled)| Command::Recorder(RecorderCommand::Arm(track, enabled))),
        "rec-arm-toggle" => parse_track(argument, "rec-arm-toggle")
            .map(|track| Command::Recorder(RecorderCommand::ArmToggle(track))),
        "rec-arm-all" => parse_bool(argument, "rec-arm-all")
            .map(|armed| Command::Recorder(RecorderCommand::ArmAll(armed))),
        "rec-arm-range" => {
            parse_track_range_bool(argument, "rec-arm-range").map(|(start, end, armed)| {
                Command::Recorder(RecorderCommand::ArmRange(start, end, armed))
            })
        }
        "rec-jog" => parse_i32(argument, "rec-jog")
            .map(|delta| Command::Recorder(RecorderCommand::Jog(delta))),
        "rec-scrub" => parse_scrub(argument).map(Command::Recorder),
        "rec-auto-input" => parse_bool(argument, "rec-auto-input")
            .map(|enabled| Command::Recorder(RecorderCommand::AutoInput(enabled))),
        "rec-auto-rec" => parse_bool(argument, "rec-auto-rec")
            .map(|enabled| Command::Recorder(RecorderCommand::AutoRec(enabled))),
        "rec-all-input" => parse_bool(argument, "rec-all-input")
            .map(|enabled| Command::Recorder(RecorderCommand::AllInput(enabled))),
        "rec-record" => parse_bool(argument, "rec-record")
            .map(|enabled| Command::Recorder(RecorderCommand::Record(enabled))),
        "rec-rehearse" => parse_bool(argument, "rec-rehearse")
            .map(|enabled| Command::Recorder(RecorderCommand::Rehearse(enabled))),
        "rec-punch" => parse_bool(argument, "rec-punch")
            .map(|enabled| Command::Recorder(RecorderCommand::Punch(enabled))),
        "rec-route" => InputRoutingPreset::parse(argument)
            .map(|preset| Command::Recorder(RecorderCommand::Route(preset)))
            .ok_or_else(|| format!("invalid routing preset: {argument}")),
        "rec-peakmode" => match argument.is_empty() {
            true => Ok(Command::Recorder(RecorderCommand::PeakMode)),
            false => Err(format!("invalid rec-peakmode arguments: {argument}")),
        },
        "rec-peakclear" => match argument.is_empty() {
            true => Ok(Command::Recorder(RecorderCommand::PeakClear)),
            false => Err(format!("invalid rec-peakclear arguments: {argument}")),
        },
        "rec-track-select" => parse_track(argument, "rec-track-select")
            .map(|track| Command::Recorder(RecorderCommand::TrackSelectToggle(track))),
        "rec-leds" => parse_bool(argument, "rec-leds")
            .map(|enabled| Command::Recorder(RecorderCommand::LedTest(enabled))),
        "rec-preview" => parse_path(argument, "rec-preview")
            .map(|path| Command::Recorder(RecorderCommand::Preview(path))),
        "track-select" => parse_track(argument, "track-select")
            .map(|track| Command::Recorder(RecorderCommand::TrackSelectToggle(track))),
        "mix-select" => parse_track(argument, "mix-select")
            .map(|track| Command::Mixer(MixerCommand::Select(track))),
        "mix-fader" => parse_track_float(argument, "mix-fader")
            .map(|(track, value)| Command::Mixer(MixerCommand::Fader(track, value))),
        "mix-pan" => parse_track_float(argument, "mix-pan")
            .map(|(track, value)| Command::Mixer(MixerCommand::Pan(track, value))),
        "mix-mute" => parse_track_bool(argument, "mix-mute")
            .map(|(track, value)| Command::Mixer(MixerCommand::Mute(track, value))),
        "mix-solo" => parse_track_bool(argument, "mix-solo")
            .map(|(track, value)| Command::Mixer(MixerCommand::Solo(track, value))),
        "mix-bypass" => parse_track_bool(argument, "mix-bypass")
            .map(|(track, value)| Command::Mixer(MixerCommand::Bypass(track, value))),
        "mix-load" => {
            parse_path(argument, "mix-load").map(|path| Command::Mixer(MixerCommand::Load(path)))
        }
        "mix-save" => {
            parse_path(argument, "mix-save").map(|path| Command::Mixer(MixerCommand::Save(path)))
        }
        _ => Err(format!("unknown command: {verb}")),
    }
}

/// Current UI selection, exposed through the control socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub tab: String,
    pub tab_visible: bool,
    pub project: Option<usize>,
    pub song: Option<usize>,
    pub project_count: usize,
    pub song_count: usize,
    pub track_slips: Vec<i32>,
    pub transport: String,
    pub position_wample: u32,
    pub loop_enabled: bool,
    pub set_locate: bool,
    pub auto_input: bool,
    pub auto_rec: bool,
    pub auto_play: bool,
    pub auto_return: bool,
    pub all_input: bool,
    pub record_ready: bool,
    pub recording: bool,
    pub rehearse: bool,
    pub punch_enabled: bool,
    pub punch_in_wample: u32,
    pub punch_out_wample: u32,
    pub input_routing: String,
    pub armed_tracks: Vec<bool>,
    pub capture_rate: u32,
    pub rate_mismatch: bool,
    pub drive_bytes_per_second: u64,
    pub capture_bytes_per_second: u64,
    pub drive_speed_ok: bool,
    pub drive_max_stall_ms: u64,
    pub peak_mode: PeakMode,
    pub peak_track_mode: PeakMode,
    pub selected_channel: usize,
    pub mixer_bypass: bool,
    pub master_fader: String,
    pub status_message: String,
    pub drive_write_enabled: bool,
    pub audio_backend: String,
    pub audio_running: bool,
    pub copy_format: CopyFormat,
    pub transfer_image: String,
    pub transfer_volume: String,
    pub transfer_project: String,
    pub transfer_song: String,
    pub transfer_rate: u32,
    pub transfer_tracks: u32,
    pub transfer_copies: u32,
    pub transfer_list: String,
    pub transfer_sources: usize,
    pub transfer_overwrite: bool,
    pub transfer_running: bool,
    pub transfer_percent: u32,
    pub transfer_cancelled: bool,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            tab: String::new(),
            tab_visible: false,
            project: None,
            song: None,
            project_count: 0,
            song_count: 0,
            track_slips: Vec::new(),
            transport: "STOP".to_owned(),
            position_wample: 0,
            loop_enabled: false,
            set_locate: false,
            auto_input: false,
            auto_rec: false,
            auto_play: false,
            auto_return: false,
            all_input: false,
            record_ready: false,
            recording: false,
            rehearse: false,
            punch_enabled: false,
            punch_in_wample: 0,
            punch_out_wample: 0,
            input_routing: "l-odd-r-even".to_owned(),
            armed_tracks: Vec::new(),
            capture_rate: 48_000,
            rate_mismatch: false,
            drive_bytes_per_second: 0,
            capture_bytes_per_second: 0,
            drive_speed_ok: false,
            drive_max_stall_ms: 0,
            peak_mode: PeakMode::default(),
            peak_track_mode: PeakMode::default(),
            selected_channel: 0,
            mixer_bypass: true,
            master_fader: "90".to_owned(),
            status_message: String::new(),
            drive_write_enabled: false,
            audio_backend: "none".to_owned(),
            audio_running: false,
            copy_format: CopyFormat::Wav24,
            transfer_image: "none".to_owned(),
            transfer_volume: "Drive Name".to_owned(),
            transfer_project: "Proj Name".to_owned(),
            transfer_song: "Song Name".to_owned(),
            transfer_rate: 48_000,
            transfer_tracks: 24,
            transfer_copies: 4,
            transfer_list: "none".to_owned(),
            transfer_sources: 0,
            transfer_overwrite: false,
            transfer_running: false,
            transfer_percent: 0,
            transfer_cancelled: false,
        }
    }
}

impl Snapshot {
    /// Copy the scripted transfer settings into this snapshot.
    pub fn with_transfer(mut self, settings: &TransferSettings) -> Self {
        self.transfer_image = path_text(settings.image.as_deref());
        self.transfer_volume = settings.volume_name.clone();
        self.transfer_project = settings.project_name.clone();
        self.transfer_song = settings.song_name.clone();
        self.transfer_rate = settings.sample_rate;
        self.transfer_tracks = settings.logical_tracks;
        self.transfer_copies = settings.copies;
        self.transfer_list = path_text(settings.list.as_deref());
        self.transfer_sources = settings.sources.len();
        self.transfer_overwrite = settings.overwrite;
        self
    }

    /// Render the snapshot as newline-separated `key=value` pairs.
    pub fn text(&self) -> String {
        format!(
            "{}{}{}{}",
            self.selection_fields(),
            self.recorder_fields(),
            self.mixer_fields(),
            self.transfer_fields()
        )
    }

    fn selection_fields(&self) -> String {
        let project = self
            .project
            .map_or_else(|| "none".to_owned(), |value| value.to_string());
        let song = self
            .song
            .map_or_else(|| "none".to_owned(), |value| value.to_string());
        let track_slips = self
            .track_slips
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "tab={}\ntab_visible={}\nproject={project}\nsong={song}\nprojects={}\nsongs={}\ntrack_slips={track_slips}\n",
            self.tab, self.tab_visible, self.project_count, self.song_count
        )
    }

    fn recorder_fields(&self) -> String {
        let armed_tracks = self
            .armed_tracks
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "transport={}\nposition_wample={}\nloop_enabled={}\nset_locate={}\nauto_input={}\nauto_rec={}\nauto_play={}\nauto_return={}\nall_input={}\nrecord_ready={}\nrecording={}\nrehearse={}\npunch_enabled={}\npunch_in_wample={}\npunch_out_wample={}\ninput_routing={}\narmed_tracks={armed_tracks}\ncapture_rate={}\nrate_mismatch={}\ndrive_bytes_per_second={}\ncapture_bytes_per_second={}\ndrive_speed_ok={}\ndrive_max_stall_ms={}\n",
            self.transport,
            self.position_wample,
            self.loop_enabled,
            self.set_locate,
            self.auto_input,
            self.auto_rec,
            self.auto_play,
            self.auto_return,
            self.all_input,
            self.record_ready,
            self.recording,
            self.rehearse,
            self.punch_enabled,
            self.punch_in_wample,
            self.punch_out_wample,
            self.input_routing,
            self.capture_rate,
            self.rate_mismatch,
            self.drive_bytes_per_second,
            self.capture_bytes_per_second,
            self.drive_speed_ok,
            self.drive_max_stall_ms
        )
    }

    fn mixer_fields(&self) -> String {
        format!(
            "peak_mode={}\npeak_track_mode={}\nselected_channel={}\nmixer_bypass={}\nmaster_fader={}\nstatus_message={}\ndrive_write_enabled={}\naudio_backend={}\naudio_running={}\n",
            self.peak_mode.name(),
            self.peak_track_mode.name(),
            self.selected_channel,
            self.mixer_bypass,
            self.master_fader,
            self.status_message,
            self.drive_write_enabled,
            self.audio_backend,
            self.audio_running
        )
    }

    fn transfer_fields(&self) -> String {
        format!(
            "copy_format={}\ntransfer_image={}\ntransfer_volume={}\ntransfer_project={}\ntransfer_song={}\ntransfer_rate={}\ntransfer_tracks={}\ntransfer_copies={}\ntransfer_list={}\ntransfer_sources={}\ntransfer_overwrite={}\ntransfer_running={}\ntransfer_percent={}\ntransfer_cancelled={}\n",
            self.copy_format.name(),
            self.transfer_image,
            self.transfer_volume,
            self.transfer_project,
            self.transfer_song,
            self.transfer_rate,
            self.transfer_tracks,
            self.transfer_copies,
            self.transfer_list,
            self.transfer_sources,
            self.transfer_overwrite,
            self.transfer_running,
            self.transfer_percent,
            self.transfer_cancelled
        )
    }
}

fn path_text(path: Option<&Path>) -> String {
    path.map_or_else(
        || "none".to_owned(),
        |value| value.to_string_lossy().into_owned(),
    )
}

/// A running control server.
#[derive(Debug)]
pub struct SocketServer {
    #[cfg(unix)]
    path: PathBuf,
}

#[cfg(unix)]
impl Drop for SocketServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Start a control server that forwards commands to the UI thread.
#[cfg(unix)]
pub fn start_socket_server<S, C, T>(
    path: impl AsRef<Path>,
    send: S,
    cancel: C,
    snapshot: T,
) -> Result<SocketServer, String>
where
    S: Fn(Command) + Send + 'static,
    C: Fn() + Send + 'static,
    T: Fn() -> Snapshot + Send + 'static,
{
    let path = path.as_ref().to_path_buf();
    let listener = UnixListener::bind(&path)
        .map_err(|error| format!("Cannot bind control socket {}: {error}", path.display()))?;
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            handle_client(stream, &send, &cancel, &snapshot);
        }
    });
    Ok(SocketServer { path })
}

#[cfg(not(unix))]
pub fn start_socket_server<S, C, T>(
    path: impl AsRef<Path>,
    _send: S,
    _cancel: C,
    _snapshot: T,
) -> Result<SocketServer, String>
where
    S: Fn(Command) + Send + 'static,
    C: Fn() + Send + 'static,
    T: Fn() -> Snapshot + Send + 'static,
{
    let path = path.as_ref();
    Err(format!(
        "control socket is not supported on this platform: {}",
        path.display()
    ))
}

#[cfg(unix)]
fn handle_client<S, C, T>(mut stream: UnixStream, send: &S, cancel: &C, snapshot: &T)
where
    S: Fn(Command),
    C: Fn(),
    T: Fn() -> Snapshot,
{
    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let reader = BufReader::new(reader_stream);
    for line in reader.lines().map_while(Result::ok) {
        match parse_command(&line) {
            Ok(Command::State) => {
                let _ = stream.write_all(snapshot().text().as_bytes());
            }
            Ok(Command::Quit) => {
                send(Command::Quit);
                let _ = writeln!(stream, "ok");
                break;
            }
            Ok(Command::TransferCancel) => {
                cancel();
                send(Command::TransferCancel);
                let _ = writeln!(stream, "ok");
            }
            Ok(command) => {
                send(command);
                let _ = writeln!(stream, "ok");
            }
            Err(error) => {
                let _ = writeln!(stream, "error: {error}");
            }
        }
        let _ = stream.flush();
    }
}

fn parse_track_path(argument: &str) -> Result<(u32, PathBuf), String> {
    let (track, path) = argument
        .split_once(char::is_whitespace)
        .ok_or_else(|| "to-hd24-file requires a track and path".to_owned())?;
    let track = parse_track(track, "to-hd24")?;
    let path = path.trim();
    if path.is_empty() {
        return Err("to-hd24-file requires a path".to_owned());
    }
    Ok((track, PathBuf::from(path)))
}

fn parse_transfer_image(argument: &str) -> Result<(PathBuf, String, String), String> {
    let tokens = parse_tokens(argument, "transfer-image")?;
    if tokens.len() != 3 {
        return Err("transfer-image requires a path, volume and project".to_owned());
    }
    Ok((
        PathBuf::from(&tokens[0]),
        tokens[1].clone(),
        tokens[2].clone(),
    ))
}

fn parse_transfer_song(argument: &str) -> Result<(String, u32, u32), String> {
    let tokens = parse_tokens(argument, "transfer-song")?;
    if tokens.len() != 3 {
        return Err("transfer-song requires a name, rate and track count".to_owned());
    }
    let rate = parse_transfer_rate(&tokens[1])?;
    let tracks = parse_track(&tokens[2], "transfer-song")?;
    Ok((tokens[0].clone(), rate, tracks))
}

fn parse_transfer_copies(argument: &str) -> Result<u32, String> {
    let tokens = parse_tokens(argument, "transfer-copies")?;
    if tokens.len() != 1 {
        return Err("transfer-copies requires one positive integer".to_owned());
    }
    let copies = tokens[0]
        .parse::<u32>()
        .map_err(|_| format!("invalid copy count: {}", tokens[0]))?;
    if copies == 0 {
        return Err("copy count must be greater than zero".to_owned());
    }
    Ok(copies)
}

fn parse_transfer_rate(value: &str) -> Result<u32, String> {
    let rate = value
        .parse::<u32>()
        .map_err(|_| format!("invalid transfer rate: {value}"))?;
    if matches!(rate, 44_100 | 48_000 | 88_200 | 96_000) {
        return Ok(rate);
    }
    Err(format!("invalid transfer rate: {value}"))
}

fn parse_tokens(argument: &str, name: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut started = false;
    for character in argument.chars() {
        if let Some(marker) = quote {
            if character == marker {
                quote = None;
            } else {
                current.push(character);
            }
            continue;
        }
        match character {
            '"' | '\'' => {
                quote = Some(character);
                started = true;
            }
            character if character.is_whitespace() => {
                if started {
                    tokens.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            character => {
                current.push(character);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err(format!("unterminated quote in {name} arguments"));
    }
    if started {
        tokens.push(current);
    }
    Ok(tokens)
}

fn parse_track_action(argument: &str) -> Result<(u32, u32), String> {
    let (track, action) = argument
        .split_once(char::is_whitespace)
        .ok_or_else(|| "to-hd24-action requires a track and action".to_owned())?;
    let track = parse_track(track, "to-hd24")?;
    Ok((track, parse_action_index(action)?))
}

fn parse_action_index(value: &str) -> Result<u32, String> {
    if let Ok(index) = value.trim().parse::<u32>() {
        return validate_action_index(index);
    }
    let normalized = normalize(value);
    let channel = normalized
        .strip_prefix("tr")
        .or_else(|| normalized.strip_prefix("track"))
        .and_then(|value| value.trim_start_matches('.').parse::<u32>().ok());
    if let Some(channel) = channel {
        return validate_action_index(channel + 2);
    }
    match normalized.as_str() {
        "erase" => Ok(0),
        "smpte" => Ok(1),
        "mono" => Ok(2),
        _ => Err(format!("invalid track action: {value}")),
    }
}

fn validate_action_index(index: u32) -> Result<u32, String> {
    if index <= 26 {
        return Ok(index);
    }
    Err(format!("track action out of range: {index}"))
}

fn parse_index(value: &str) -> Result<usize, String> {
    value
        .parse::<usize>()
        .map_err(|_| format!("invalid index: {value}"))
}

fn parse_lengthen(argument: &str) -> Result<(u32, bool), String> {
    let mut parts = argument.split_whitespace();
    let Some(wamples) = parts.next() else {
        return Err("lengthen requires a length in wamples".to_owned());
    };
    let Some(mode) = parts.next() else {
        return Err("lengthen requires silence or keep".to_owned());
    };
    if parts.next().is_some() {
        return Err(format!("invalid lengthen arguments: {argument}"));
    }
    let wamples = wamples
        .parse::<u32>()
        .map_err(|_| format!("invalid length: {wamples}"))?;
    let silence = match mode.to_ascii_lowercase().as_str() {
        "silence" | "1" => true,
        "keep" | "0" => false,
        _ => return Err(format!("invalid lengthen mode: {mode}")),
    };
    Ok((wamples, silence))
}

fn parse_path_with_mode(argument: &str) -> Result<(PathBuf, bool), String> {
    let (mode, path) = argument
        .split_once(char::is_whitespace)
        .ok_or_else(|| "command requires a mode (new|overwrite) and path".to_owned())?;
    let path = path.trim();
    if path.is_empty() {
        return Err("command requires a path".to_owned());
    }
    let overwrite = match mode.to_ascii_lowercase().as_str() {
        "new" => false,
        "overwrite" => true,
        _ => return Err(format!("invalid save-image mode: {mode}")),
    };
    Ok((PathBuf::from(path), overwrite))
}

fn parse_format_image(argument: &str) -> Result<(PathBuf, String, String), String> {
    let mut parts = argument.split_whitespace();
    let Some(path) = parts.next() else {
        return Err("format-image requires a path".to_owned());
    };
    let Some(volume) = parts.next() else {
        return Err("format-image requires a volume name".to_owned());
    };
    let Some(project) = parts.next() else {
        return Err("format-image requires a project name".to_owned());
    };
    if parts.next().is_some() {
        return Err(format!("invalid format-image arguments: {argument}"));
    }
    Ok((PathBuf::from(path), volume.to_owned(), project.to_owned()))
}

fn parse_track_selection(argument: &str) -> Result<TrackSelection, String> {
    let value = argument.trim();
    match value.to_ascii_lowercase().as_str() {
        "all" => return Ok(TrackSelection::All),
        "none" => return Ok(TrackSelection::None),
        "invert" => return Ok(TrackSelection::Invert),
        "" => return Err("copy-tracks requires a selection".to_owned()),
        _ => {}
    }
    let mut tracks = Vec::new();
    for entry in value.split(',') {
        let number = entry
            .trim()
            .parse::<u32>()
            .map_err(|_| format!("invalid track number: {entry}"))?;
        if number == 0 || number > 24 {
            return Err(format!("track number out of range: {number}"));
        }
        tracks.push(number);
    }
    Ok(TrackSelection::List(tracks))
}

fn parse_copy_rate(argument: &str) -> Result<Option<u32>, String> {
    let value = argument.trim();
    if value.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let rate = value
        .parse::<u32>()
        .map_err(|_| format!("invalid copy rate: {argument}"))?;
    if rate == 0 {
        return Err("copy rate must be greater than zero".to_owned());
    }
    Ok(Some(rate))
}

fn parse_copy_range(argument: &str) -> Result<Option<(u32, u32)>, String> {
    let value = argument.trim();
    if value.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let mut parts = value.split_whitespace();
    let Some(start) = parts.next() else {
        return Err("copy-range requires start and end wamples".to_owned());
    };
    let Some(end) = parts.next() else {
        return Err("copy-range requires start and end wamples".to_owned());
    };
    if parts.next().is_some() {
        return Err(format!("invalid copy-range arguments: {argument}"));
    }
    let start = start
        .parse::<u32>()
        .map_err(|_| format!("invalid range start: {start}"))?;
    let end = end
        .parse::<u32>()
        .map_err(|_| format!("invalid range end: {end}"))?;
    Ok(Some((start, end)))
}

fn parse_copy_split(argument: &str) -> Result<Option<u64>, String> {
    let value = argument.trim();
    if value.eq_ignore_ascii_case("off") || value.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    if value.eq_ignore_ascii_case("on") {
        return Ok(Some(hd24_rust::DEFAULT_SPLIT_BYTES));
    }
    let bytes = value
        .parse::<u64>()
        .map_err(|_| format!("invalid copy split size: {argument}"))?;
    if bytes == 0 {
        return Err("copy split size must be greater than zero".to_owned());
    }
    Ok(Some(bytes))
}

fn parse_copy_mix(argument: &str) -> Result<MixdownSelection, String> {
    match argument.trim().to_ascii_lowercase().as_str() {
        "none" | "off" => Ok(MixdownSelection::None),
        "left" => Ok(MixdownSelection::Left),
        "right" => Ok(MixdownSelection::Right),
        "both" | "on" => Ok(MixdownSelection::Both),
        _ => Err(format!("invalid copy mix source: {argument}")),
    }
}

fn parse_wample(argument: &str) -> Result<u32, String> {
    argument
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("invalid wample offset: {argument}"))
}

fn parse_i32(argument: &str, name: &str) -> Result<i32, String> {
    argument
        .trim()
        .parse::<i32>()
        .map_err(|_| format!("invalid {name} delta: {argument}"))
}

fn parse_bool(argument: &str, name: &str) -> Result<bool, String> {
    match argument.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" => Ok(true),
        "off" | "false" | "0" => Ok(false),
        _ => Err(format!("invalid {name} value: {argument}")),
    }
}

fn parse_scrub(argument: &str) -> Result<RecorderCommand, String> {
    match argument.trim().to_ascii_lowercase().as_str() {
        "forward" | "ffwd" => Ok(RecorderCommand::ScrubStart(ScrubDirection::Forward)),
        "backward" | "rew" => Ok(RecorderCommand::ScrubStart(ScrubDirection::Backward)),
        "stop" | "off" | "0" => Ok(RecorderCommand::ScrubStop),
        _ => Err(format!("invalid rec-scrub direction: {argument}")),
    }
}

fn parse_track(argument: &str, name: &str) -> Result<u32, String> {
    let track = argument
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("invalid {name} track: {argument}"))?;
    if track == 0 || track as usize > hd24_rust::MAX_TRACKS {
        return Err(format!("{name} track out of range: {track}"));
    }
    Ok(track)
}

fn parse_track_parts<'a>(argument: &'a str, name: &str) -> Result<(&'a str, &'a str), String> {
    let (track, value) = argument
        .split_once(char::is_whitespace)
        .ok_or_else(|| format!("{name} requires a track and value"))?;
    let value = value.trim();
    if value.is_empty() {
        return Err(format!("{name} requires a value"));
    }
    Ok((track.trim(), value))
}

fn parse_track_bool(argument: &str, name: &str) -> Result<(u32, bool), String> {
    let (track, value) = parse_track_parts(argument, name)?;
    Ok((parse_track(track, name)?, parse_bool(value, name)?))
}

fn parse_track_i32(argument: &str, name: &str) -> Result<(u32, i32), String> {
    let (track, value) = parse_track_parts(argument, name)?;
    Ok((parse_track(track, name)?, parse_i32(value, name)?))
}

fn parse_track_range_bool(argument: &str, name: &str) -> Result<(u32, u32, bool), String> {
    let mut parts = argument.split_whitespace();
    let start = parts
        .next()
        .ok_or_else(|| format!("{name} requires a start track"))?;
    let end = parts
        .next()
        .ok_or_else(|| format!("{name} requires an end track"))?;
    let value = parts
        .next()
        .ok_or_else(|| format!("{name} requires a value"))?;
    if parts.next().is_some() {
        return Err(format!("invalid {name} arguments: {argument}"));
    }
    Ok((
        parse_track(start, name)?,
        parse_track(end, name)?,
        parse_bool(value, name)?,
    ))
}

fn parse_track_float(argument: &str, name: &str) -> Result<(u32, f32), String> {
    let (track, value) = parse_track_parts(argument, name)?;
    let number = value
        .parse::<f32>()
        .map_err(|_| format!("invalid {name} value: {value}"))?;
    if !number.is_finite() {
        return Err(format!("invalid {name} value: {value}"));
    }
    Ok((parse_track(track, name)?, number))
}

fn parse_path(argument: &str, name: &str) -> Result<PathBuf, String> {
    let value = argument.trim();
    if value.is_empty() {
        return Err(format!("{name} requires a path"));
    }
    Ok(PathBuf::from(value))
}

fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|character| {
            !character.is_whitespace()
                && *character != '-'
                && *character != '_'
                && *character != '/'
        })
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
#[path = "control/tests.rs"]
mod tests;
