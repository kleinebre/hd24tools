//! Transport and track-arm state for the Recorder tab.
//!
//! The state is deliberately independent of JACK/PortAudio so the UI and
//! control API can be tested without audio hardware.

use std::error::Error;
use std::fmt;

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
}

/// Errors raised while editing recorder state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecorderError {
    /// Track index is outside the mixer.
    InvalidTrack(usize),
    /// Loop bounds are empty or outside the song.
    InvalidLoop { start: u32, end: u32 },
}

impl fmt::Display for RecorderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTrack(index) => write!(formatter, "track out of range: {index}"),
            Self::InvalidLoop { start, end } => {
                write!(formatter, "invalid loop range: {start}..{end}")
            }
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
    /// AUTO REC toggle state. Punch-in behaviour is not wired up yet.
    pub auto_rec: bool,
    pub all_input: bool,
    /// Number of logical tracks in the selected song.
    pub logical_channels: usize,
    /// Per-track record-arm flags.
    pub armed: Vec<bool>,
    /// Zero-based selected track.
    pub selected_track: usize,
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
            all_input: false,
            logical_channels: tracks,
            armed: vec![false; tracks],
            selected_track: 0,
        }
    }

    /// Start playback.
    pub fn play(&mut self) {
        self.transport = TransportState::Playing;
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
    }

    /// Move the playhead, clamped to the selected song.
    pub fn seek(&mut self, wample: u32) {
        self.position_wample = wample.min(self.song_wamples);
    }

    /// Advance the playhead by `wamples`, honouring loop and end-of-song.
    pub fn advance(&mut self, wamples: u32) {
        if self.loop_enabled && self.loop_start < self.loop_end {
            self.advance_looping(wamples);
            return;
        }
        self.position_wample = self
            .position_wample
            .saturating_add(wamples)
            .min(self.song_wamples);
        if self.position_wample >= self.song_wamples {
            self.stop();
        }
    }

    /// Set the song length.
    pub fn set_song_length(&mut self, wamples: u32) {
        self.song_wamples = wamples;
        self.seek(self.position_wample);
        self.loop_end = self.loop_end.min(wamples);
        if self.loop_start >= self.loop_end {
            self.loop_enabled = false;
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
        self.loop_enabled = enabled;
        Ok(())
    }

    pub fn set_logical_channels(&mut self, channels: usize) {
        let channels = channels.min(self.armed.len());
        self.logical_channels = channels;
        self.armed.fill(false);
        if self.selected_track >= channels {
            self.selected_track = 0;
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
    }

    pub fn set_auto_input(&mut self, enabled: bool) {
        self.auto_input = enabled;
    }

    pub fn toggle_auto_input(&mut self) -> bool {
        self.auto_input = !self.auto_input;
        self.auto_input
    }

    pub fn set_auto_rec(&mut self, enabled: bool) {
        self.auto_rec = enabled;
    }

    pub fn toggle_auto_rec(&mut self) -> bool {
        self.auto_rec = !self.auto_rec;
        self.auto_rec
    }

    pub fn set_all_input(&mut self, enabled: bool) {
        self.all_input = enabled;
    }

    pub fn toggle_all_input(&mut self) -> bool {
        self.all_input = !self.all_input;
        self.all_input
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
        !(self.transport == TransportState::Playing && self.auto_input)
    }

    /// Select a track.
    pub fn select_track(&mut self, track: usize) -> Result<(), RecorderError> {
        if track >= self.armed.len() {
            return Err(RecorderError::InvalidTrack(track));
        }
        self.selected_track = track;
        Ok(())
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
        let base = if (self.loop_start..self.loop_end).contains(&current) {
            current
        } else {
            self.loop_start
        };
        let target = base.saturating_add(wamples);
        self.position_wample = self.loop_start + ((target - self.loop_start) % span);
    }
}

#[cfg(test)]
#[path = "recorder/tests.rs"]
mod tests;
