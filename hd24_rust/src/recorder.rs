//! Transport and track-arm state for the Recorder tab.
//!
//! The state is deliberately independent of JACK/PortAudio so the UI and
//! control API can be tested without audio hardware.

use std::error::Error;
use std::fmt;
use std::time::Duration;

use crate::mount_speed::required_capture_bytes_per_second;

/// Playback state shown by the Recorder tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TransportState {
    /// Playback is stopped.
    #[default]
    Stopped,
    /// Playback is running.
    Playing,
    /// Playback is paused.
    Paused,
    /// Playback is scrubbing at a variable rate (STOP + REW/FFWD).
    Scrubbing,
}

/// Direction of a stop+REW/FFWD scrub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrubDirection {
    /// Scrub towards the end of the song.
    Forward,
    /// Scrub towards the start of the song.
    Backward,
}

impl ScrubDirection {
    /// Unit direction applied to the playhead each frame.
    pub fn sign(self) -> f64 {
        match self {
            Self::Forward => 1.0,
            Self::Backward => -1.0,
        }
    }

    /// The direction produced by a REW/FFWD button press.
    pub fn from_forward(forward: bool) -> Self {
        if forward {
            Self::Forward
        } else {
            Self::Backward
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InputRoutingPreset {
    #[default]
    LeftOddRightEven,
    RightOddLeftEven,
    MixToMono,
    LeftOnly,
    RightOnly,
}

impl InputRoutingPreset {
    pub const ALL: [Self; 5] = [
        Self::LeftOddRightEven,
        Self::RightOddLeftEven,
        Self::MixToMono,
        Self::LeftOnly,
        Self::RightOnly,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::LeftOddRightEven => "l-odd-r-even",
            Self::RightOddLeftEven => "r-odd-l-even",
            Self::MixToMono => "mix-to-mono",
            Self::LeftOnly => "left-only",
            Self::RightOnly => "right-only",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preset| preset.as_str() == value)
    }

    pub fn ui_index(self) -> i32 {
        match self {
            Self::LeftOddRightEven => 0,
            Self::RightOddLeftEven => 1,
            Self::MixToMono => 2,
            Self::LeftOnly => 3,
            Self::RightOnly => 4,
        }
    }

    pub fn from_ui_index(index: i32) -> Option<Self> {
        usize::try_from(index)
            .ok()
            .and_then(|index| Self::ALL.get(index).copied())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackInputSource {
    None,
    StereoLeft,
    StereoRight,
    StereoMix,
    JackPort(usize),
}

/// Errors raised while editing recorder state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecorderError {
    /// Track index is outside the mixer.
    InvalidTrack(usize),
    /// Loop bounds are empty or outside the song.
    InvalidLoop {
        start: u32,
        end: u32,
    },
    RecordingUnavailable,
    TrackSelectionUnavailable,
    /// Measured drive throughput cannot sustain the capture rate.
    DriveTooSlow {
        measured_bytes_per_second: u64,
        required_bytes_per_second: u64,
    },
}

impl fmt::Display for RecorderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTrack(index) => write!(formatter, "track out of range: {index}"),
            Self::InvalidLoop { start, end } => {
                write!(formatter, "invalid loop range: {start}..{end}")
            }
            Self::RecordingUnavailable => write!(formatter, "recording is unavailable"),
            Self::TrackSelectionUnavailable => {
                write!(
                    formatter,
                    "track selection is unavailable while playing or recording"
                )
            }
            Self::DriveTooSlow {
                measured_bytes_per_second,
                required_bytes_per_second,
            } => write!(
                formatter,
                "drive too slow for capture rate ({measured_bytes_per_second} B/s, need {required_bytes_per_second} B/s)"
            ),
        }
    }
}

impl Error for RecorderError {}

/// Mutable transport state for one selected song.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecorderState {
    /// Current transport state.
    pub transport: TransportState,
    /// Playhead position in interleaved wamples.
    pub position_wample: u32,
    /// Length of the selected song in interleaved wamples.
    pub song_wamples: u32,
    /// Sample rate of the selected song.
    pub sample_rate: u32,
    /// Whether playback loops.
    pub loop_enabled: bool,
    /// First wample of the loop.
    pub loop_start: u32,
    /// Wample just past the loop.
    pub loop_end: u32,
    pub auto_input: bool,
    pub auto_rec: bool,
    pub auto_play: bool,
    pub auto_return: bool,
    pub all_input: bool,
    pub record_ready: bool,
    pub recording: bool,
    pub punch_enabled: bool,
    pub punch_in_wample: u32,
    pub punch_out_wample: u32,
    pub rehearsal: bool,
    pub input_routing: InputRoutingPreset,
    pub writable: bool,
    pub write_protected: bool,
    pub input_available: bool,
    pub jack_rate: Option<u32>,
    drive_bytes_per_second: u64,
    drive_max_stall: Duration,
    pub track_inputs: Vec<Option<TrackInputSource>>,
    auto_engaged: bool,
    /// Number of logical tracks in the selected song.
    pub logical_channels: usize,
    /// Per-track record-arm flags.
    pub armed: Vec<bool>,
    /// Zero-based selected track.
    pub selected_track: usize,
    /// Per-track meter selection flags.
    pub track_selected: Vec<bool>,
}

impl RecorderState {
    /// Build stopped state for `tracks` strips.
    pub fn new(tracks: usize, sample_rate: u32) -> Self {
        Self {
            transport: TransportState::Stopped,
            position_wample: 0,
            song_wamples: sample_rate,
            sample_rate,
            loop_enabled: false,
            loop_start: 0,
            loop_end: sample_rate,
            auto_input: false,
            auto_rec: false,
            auto_play: false,
            auto_return: false,
            all_input: false,
            record_ready: false,
            recording: false,
            punch_enabled: false,
            punch_in_wample: 0,
            punch_out_wample: sample_rate,
            rehearsal: false,
            input_routing: InputRoutingPreset::default(),
            writable: true,
            write_protected: false,
            input_available: true,
            jack_rate: None,
            drive_bytes_per_second: 0,
            drive_max_stall: Duration::ZERO,
            track_inputs: vec![None; tracks],
            auto_engaged: false,
            logical_channels: tracks,
            armed: vec![false; tracks],
            selected_track: 0,
            track_selected: vec![false; tracks],
        }
    }

    /// Start playback.
    pub fn play(&mut self) {
        self.transport = TransportState::Playing;
        if self.record_ready && !self.auto_rec {
            self.punch_in_wample = self.position_wample;
            self.recording = self.can_capture();
            return;
        }
        self.refresh_capture();
    }

    /// Pause playback.
    pub fn pause(&mut self) {
        if self.transport == TransportState::Playing {
            self.transport = TransportState::Paused;
        }
    }

    /// Stop playback.
    pub fn stop(&mut self) {
        self.transport = TransportState::Stopped;
        self.recording = false;
        self.record_ready = false;
        self.auto_engaged = false;
    }

    /// Enter the scrub transport state (STOP held while REW/FFWD is held).
    pub fn scrub_start(&mut self) {
        self.transport = TransportState::Scrubbing;
        self.recording = false;
    }

    /// Leave the scrub transport state without clearing any other flags.
    pub fn scrub_stop(&mut self) {
        if self.transport == TransportState::Scrubbing {
            self.transport = TransportState::Stopped;
        }
    }

    /// Whether the transport is currently scrubbing.
    pub fn is_scrubbing(&self) -> bool {
        self.transport == TransportState::Scrubbing
    }

    /// Move the playhead, clamped to the selected song.
    pub fn seek(&mut self, wample: u32) {
        self.position_wample = wample.min(self.song_wamples);
        self.refresh_capture();
    }

    /// Advance the playhead by `wamples`, honouring loop and end-of-song.
    pub fn advance(&mut self, wamples: u32) {
        if self.loop_enabled && self.loop_start < self.loop_end {
            self.advance_looping(wamples);
            self.refresh_capture();
            return;
        }
        if self.recording {
            self.position_wample = self.position_wample.saturating_add(wamples);
            self.refresh_capture();
            return;
        }
        self.position_wample = self
            .position_wample
            .saturating_add(wamples)
            .min(self.song_wamples);
        if self.position_wample >= self.song_wamples {
            self.stop();
            return;
        }
        self.refresh_capture();
    }

    /// Set the song length.
    pub fn set_song_length(&mut self, wamples: u32) {
        self.song_wamples = wamples;
        self.seek(self.position_wample);
        self.loop_end = self.loop_end.min(wamples);
        if self.loop_start >= self.loop_end {
            self.set_loop_enabled(false);
            self.loop_start = 0;
            self.loop_end = wamples;
        }
    }

    /// Set loop bounds.
    pub fn set_loop(&mut self, start: u32, end: u32, enabled: bool) -> Result<(), RecorderError> {
        if start >= end || end > self.song_wamples {
            return Err(RecorderError::InvalidLoop { start, end });
        }
        self.loop_start = start;
        self.loop_end = end;
        self.set_loop_enabled(enabled);
        Ok(())
    }

    pub fn set_loop_enabled(&mut self, enabled: bool) {
        self.loop_enabled = enabled;
        self.auto_play = enabled;
        self.auto_return = enabled;
    }

    pub fn set_logical_channels(&mut self, channels: usize) {
        let channels = channels.min(self.armed.len());
        self.logical_channels = channels;
        self.armed.fill(false);
        self.track_selected.fill(false);
        if self.selected_track >= channels {
            self.selected_track = 0;
        }
        self.refresh_capture();
    }

    pub fn copy_capture_controls_from(&mut self, other: &Self) {
        self.auto_input = other.auto_input;
        self.auto_rec = other.auto_rec;
        self.auto_play = other.auto_play;
        self.auto_return = other.auto_return;
        self.all_input = other.all_input;
        self.record_ready = other.record_ready;
        self.recording = other.recording;
        self.punch_enabled = other.punch_enabled;
        self.punch_in_wample = other.punch_in_wample.min(self.song_wamples);
        self.punch_out_wample = other.punch_out_wample.min(self.song_wamples);
        self.rehearsal = other.rehearsal;
        self.input_routing = other.input_routing;
        self.writable = other.writable;
        self.write_protected = other.write_protected;
        self.input_available = other.input_available;
        self.jack_rate = other.jack_rate;
        self.drive_bytes_per_second = other.drive_bytes_per_second;
        let input_count = self.track_inputs.len().max(other.track_inputs.len());
        self.track_inputs = other.track_inputs.clone();
        self.track_inputs.resize(input_count, None);
        self.auto_engaged = other.auto_engaged;
        let armed_count = self.armed.len().max(other.armed.len());
        self.logical_channels = other.logical_channels.min(armed_count);
        self.armed = other.armed.clone();
        self.armed.resize(armed_count, false);
        self.track_selected = other.track_selected.clone();
        self.track_selected.resize(armed_count, false);
        self.selected_track = other.selected_track.min(self.armed.len().saturating_sub(1));
        self.loop_enabled = other.loop_enabled;
        self.loop_start = other.loop_start.min(self.song_wamples);
        self.loop_end = other.loop_end.min(self.song_wamples);
        if self.loop_start >= self.loop_end {
            self.set_loop_enabled(false);
        }
        self.refresh_capture();
    }

    /// Re-apply the operator's persistent settings after song metadata was
    /// reloaded.
    ///
    /// Song length, sample rate, punch points and write-protection are kept
    /// from the freshly loaded metadata; the playhead, arm flags, input
    /// mapping, loop and capture toggles are restored from `previous` so that
    /// stopping does not silently reset the Recorder tab.
    pub fn restore_user_state(&mut self, previous: &Self) {
        self.position_wample = previous.position_wample.min(self.song_wamples);
        self.input_routing = previous.input_routing;
        self.auto_input = previous.auto_input;
        self.auto_rec = previous.auto_rec;
        self.auto_play = previous.auto_play;
        self.auto_return = previous.auto_return;
        self.all_input = previous.all_input;
        self.rehearsal = previous.rehearsal;
        self.punch_enabled = previous.punch_enabled;
        let arm_count = self.armed.len().max(previous.armed.len());
        self.armed.clone_from(&previous.armed);
        self.armed.resize(arm_count, false);
        self.track_selected.clone_from(&previous.track_selected);
        self.track_selected.resize(arm_count, false);
        self.logical_channels = previous.logical_channels.min(self.armed.len());
        self.selected_track = previous
            .selected_track
            .min(self.logical_channels.saturating_sub(1));
        let input_count = self.track_inputs.len().max(previous.track_inputs.len());
        self.track_inputs.clone_from(&previous.track_inputs);
        self.track_inputs.resize(input_count, None);
        self.loop_enabled = previous.loop_enabled;
        self.loop_start = previous.loop_start.min(self.song_wamples);
        self.loop_end = previous.loop_end.min(self.song_wamples);
        if self.loop_start >= self.loop_end {
            self.set_loop_enabled(false);
        }
    }

    /// Set one track's record-arm flag.
    pub fn set_arm(&mut self, track: usize, armed: bool) -> Result<(), RecorderError> {
        if track >= self.logical_channels {
            return Err(RecorderError::InvalidTrack(track));
        }
        let stored = self
            .armed
            .get_mut(track)
            .ok_or(RecorderError::InvalidTrack(track))?;
        *stored = armed;
        self.refresh_capture();
        Ok(())
    }

    /// Toggle one track's record-arm flag.
    pub fn toggle_arm(&mut self, track: usize) -> Result<(), RecorderError> {
        let armed = self
            .armed
            .get(track)
            .copied()
            .ok_or(RecorderError::InvalidTrack(track))?;
        self.set_arm(track, !armed)
    }

    pub fn all_channels_armed(&self) -> bool {
        self.logical_channels > 0
            && self
                .armed
                .iter()
                .take(self.logical_channels)
                .all(|armed| *armed)
    }

    pub fn set_all_armed(&mut self, armed: bool) {
        for stored in self.armed.iter_mut().take(self.logical_channels) {
            *stored = armed;
        }
        self.refresh_capture();
    }

    pub fn arm_all_or_clear(&mut self) -> bool {
        if self.logical_channels == 0 {
            return false;
        }
        let arm = !self.all_channels_armed();
        self.set_all_armed(arm);
        arm
    }

    pub fn set_arm_range(&mut self, start: usize, end: usize, armed: bool) {
        let limit = self.logical_channels.min(self.armed.len());
        if limit == 0 {
            return;
        }
        let (start, end) = (start.min(end).min(limit - 1), start.max(end).min(limit - 1));
        for track in start..=end {
            if let Some(stored) = self.armed.get_mut(track) {
                *stored = armed;
            }
        }
        self.refresh_capture();
    }

    pub fn set_auto_input(&mut self, enabled: bool) {
        self.auto_input = enabled;
    }

    pub fn toggle_auto_input(&mut self) -> bool {
        self.auto_input = !self.auto_input;
        self.auto_input
    }

    pub fn set_auto_rec(&mut self, enabled: bool) {
        let was_auto_rec = self.auto_rec;
        self.auto_rec = enabled;
        if was_auto_rec && !enabled {
            self.auto_engaged = false;
            self.recording = false;
        }
    }

    pub fn toggle_auto_rec(&mut self) -> bool {
        let enabled = !self.auto_rec;
        self.set_auto_rec(enabled);
        enabled
    }

    pub fn set_all_input(&mut self, enabled: bool) {
        self.all_input = enabled;
    }

    pub fn toggle_all_input(&mut self) -> bool {
        self.all_input = !self.all_input;
        self.all_input
    }

    pub fn set_writable(&mut self, writable: bool) {
        self.writable = writable;
        self.refresh_capture();
    }

    pub fn set_write_protected(&mut self, protected: bool) {
        self.write_protected = protected;
        self.refresh_capture();
    }

    pub fn set_input_available(&mut self, available: bool) {
        self.input_available = available;
        self.refresh_capture();
    }

    pub fn set_jack_rate(&mut self, rate: Option<u32>) {
        self.jack_rate = rate;
        self.refresh_capture();
    }

    /// Record the measured sustained write throughput of the mounted drive.
    pub fn set_drive_bytes_per_second(&mut self, bytes_per_second: u64) {
        self.drive_bytes_per_second = bytes_per_second;
        self.refresh_capture();
    }

    /// Measured sustained write throughput of the mounted drive.
    pub fn drive_bytes_per_second(&self) -> u64 {
        self.drive_bytes_per_second
    }

    /// Record the longest single write or flush stall measured during the mount probe.
    pub fn set_drive_max_stall(&mut self, stall: Duration) {
        self.drive_max_stall = stall;
    }

    /// Longest single write or flush stall measured during the mount probe.
    pub fn drive_max_stall(&self) -> Duration {
        self.drive_max_stall
    }

    /// Required sustained write throughput for the current capture settings.
    pub fn capture_bytes_per_second(&self) -> u64 {
        required_capture_bytes_per_second(self.capture_rate(), self.logical_channels)
    }

    /// Whether the mounted drive can sustain the current capture settings.
    pub fn drive_speed_ok(&self) -> bool {
        self.drive_bytes_per_second > 0
            && self.drive_bytes_per_second >= self.capture_bytes_per_second()
    }

    pub fn capture_rate(&self) -> u32 {
        self.jack_rate.unwrap_or(self.sample_rate)
    }

    pub fn rate_mismatch(&self) -> bool {
        self.jack_rate.is_some_and(|rate| rate != self.sample_rate)
    }

    pub fn set_record(&mut self, enabled: bool) -> Result<(), RecorderError> {
        if !enabled {
            self.cancel_record();
            return Ok(());
        }
        if let Some(error) = self.record_unavailable_error() {
            return Err(error);
        }
        if self.transport == TransportState::Playing {
            if self.auto_rec {
                return Ok(());
            }
            self.punch_in_wample = self.position_wample;
            self.record_ready = true;
            self.recording = self.can_capture();
            return Ok(());
        }
        // set_record should not set this to true unless paired with play push and tracks are armed.
        // If paired with play push but no tracks are armed, "No Tracks Armed" must be displayed on info display.
        self.record_ready = true; // This is likely wrong
        self.auto_engaged = self.auto_rec;
        self.recording = false;
        Ok(())
    }

    pub fn set_punch_enabled(&mut self, enabled: bool) {
        self.punch_enabled = enabled;
        if !enabled && self.auto_rec {
            self.auto_engaged = false;
            self.recording = false;
            self.record_ready = false;
        }
        self.refresh_capture();
    }

    pub fn toggle_punch_enabled(&mut self) -> bool {
        self.punch_enabled = !self.punch_enabled;
        self.punch_enabled
    }

    pub fn set_punch_in(&mut self, wample: u32) {
        self.punch_in_wample = wample.min(self.song_wamples);
        self.refresh_capture();
    }

    pub fn set_punch_out(&mut self, wample: u32) -> bool {
        let wample = wample.min(self.song_wamples);
        if wample < self.punch_in_wample {
            return false;
        }
        self.punch_out_wample = wample;
        self.refresh_capture();
        true
    }

    /// Enable rehearsal: recording and punch semantics run normally, but the
    /// playback renderer discards captured audio instead of writing it.
    pub fn set_rehearsal(&mut self, enabled: bool) {
        self.rehearsal = enabled;
    }

    pub fn set_routing(&mut self, routing: InputRoutingPreset) {
        self.input_routing = routing;
    }

    pub fn set_track_input(
        &mut self,
        track: usize,
        source: TrackInputSource,
    ) -> Result<(), RecorderError> {
        let stored = self
            .track_inputs
            .get_mut(track)
            .ok_or(RecorderError::InvalidTrack(track))?;
        *stored = Some(source);
        Ok(())
    }

    pub fn input_source_for_track(&self, track: usize) -> TrackInputSource {
        if let Some(Some(source)) = self.track_inputs.get(track) {
            return *source;
        }
        if track >= self.armed.len() {
            return TrackInputSource::None;
        }
        let odd = track.is_multiple_of(2);
        match (self.input_routing, odd) {
            (InputRoutingPreset::LeftOddRightEven, true) => TrackInputSource::StereoLeft,
            (InputRoutingPreset::LeftOddRightEven, false) => TrackInputSource::StereoRight,
            (InputRoutingPreset::RightOddLeftEven, true) => TrackInputSource::StereoRight,
            (InputRoutingPreset::RightOddLeftEven, false) => TrackInputSource::StereoLeft,
            (InputRoutingPreset::MixToMono, _) => TrackInputSource::StereoMix,
            (InputRoutingPreset::LeftOnly, _) => TrackInputSource::StereoLeft,
            (InputRoutingPreset::RightOnly, _) => TrackInputSource::StereoRight,
        }
    }

    pub fn is_track_monitoring_input(&self, track: usize) -> bool {
        if self.all_input {
            return true;
        }
        if track >= self.logical_channels {
            return false;
        }
        let Some(armed) = self.armed.get(track).copied() else {
            return false;
        };
        if !armed {
            return false;
        }
        if self.transport != TransportState::Playing {
            return true;
        }
        if !self.auto_input {
            return true;
        }
        self.recording || self.is_in_punch_window()
    }

    fn record_unavailable_error(&self) -> Option<RecorderError> {
        if !self.writable || self.write_protected || !self.input_available {
            return Some(RecorderError::RecordingUnavailable);
        }
        if !self.drive_speed_ok() {
            return Some(RecorderError::DriveTooSlow {
                measured_bytes_per_second: self.drive_bytes_per_second,
                required_bytes_per_second: self.capture_bytes_per_second(),
            });
        }
        None
    }

    fn can_record(&self) -> bool {
        self.record_unavailable_error().is_none()
    }

    fn can_capture(&self) -> bool {
        self.can_record() && self.any_armed()
    }

    fn is_in_punch_window(&self) -> bool {
        if self.rehearsal {
            return self.position_is_in_gate();
        }
        self.auto_rec && self.auto_engaged && self.position_is_in_gate()
    }

    fn position_is_in_gate(&self) -> bool {
        if self.punch_out_wample <= self.punch_in_wample {
            return false;
        }
        if self.position_wample < self.punch_in_wample
            || self.position_wample >= self.punch_out_wample
        {
            return false;
        }
        if self.loop_enabled && self.loop_start < self.loop_end {
            return self.position_wample >= self.loop_start.max(self.punch_in_wample)
                && self.position_wample < self.loop_end.min(self.punch_out_wample);
        }
        true
    }

    fn refresh_capture(&mut self) {
        if self.transport != TransportState::Playing {
            self.recording = false;
            return;
        }
        if !self.can_capture() {
            self.recording = false;
            return;
        }
        if !self.auto_rec {
            return;
        }
        let inside = self.is_in_punch_window();
        let was_recording = self.recording;
        self.recording = inside;
        if was_recording && !inside {
            self.record_ready = false;
        }
    }

    fn cancel_record(&mut self) {
        if self.transport == TransportState::Playing && self.recording {
            self.punch_out_wample = self.position_wample;
        }
        self.recording = false;
        self.record_ready = false;
        self.auto_engaged = false;
    }

    /// Select a track.
    pub fn select_track(&mut self, track: usize) -> Result<(), RecorderError> {
        if track >= self.armed.len() {
            return Err(RecorderError::InvalidTrack(track));
        }
        self.selected_track = track;
        Ok(())
    }

    /// Toggle one track's meter selection.
    pub fn toggle_track_selected(&mut self, track: usize) -> Result<bool, RecorderError> {
        if self.transport != TransportState::Stopped || self.recording {
            return Err(RecorderError::TrackSelectionUnavailable);
        }
        if track >= self.track_selected.len() {
            return Err(RecorderError::InvalidTrack(track));
        }
        let selected = self
            .track_selected
            .get_mut(track)
            .ok_or(RecorderError::InvalidTrack(track))?;
        *selected = !*selected;
        Ok(*selected)
    }

    /// Return one track's meter selection.
    pub fn is_track_selected(&self, track: usize) -> bool {
        self.track_selected.get(track).copied().unwrap_or(false)
    }

    /// Clear all meter selections.
    pub fn clear_track_selection(&mut self) {
        self.track_selected.fill(false);
    }

    /// Return whether any track is armed.
    pub fn any_armed(&self) -> bool {
        self.armed
            .iter()
            .take(self.logical_channels)
            .any(|armed| *armed)
    }

    /// Return the playhead as seconds.
    pub fn position_seconds(&self) -> f64 {
        f64::from(self.position_wample) / f64::from(self.sample_rate.max(1))
    }

    fn advance_looping(&mut self, wamples: u32) {
        let span = self.loop_end - self.loop_start;
        let current = self.position_wample;
        let base = if current >= self.loop_end {
            self.loop_start
        } else {
            current
        };
        let target = base.saturating_add(wamples);
        if target < self.loop_start {
            self.position_wample = target;
            return;
        }
        self.position_wample = self.loop_start + ((target - self.loop_start) % span);
    }
}

#[cfg(test)]
#[path = "recorder/tests.rs"]
mod tests;
