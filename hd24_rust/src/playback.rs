use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::audio::{AudioError, SongAudio};
use crate::audio_backend::AudioSource;
#[cfg(jack)]
use crate::audio_backend::{JACK_TRACK_PORTS, JackRenderRequest};
use crate::fst::{WordSwapSource, physical_track_slot};
use crate::mixer::MixerState;
use crate::pcm::{decode_be_sample, encode_be_sample};
use crate::pcm_input::{InputSample, input_sample_to_i24};
use crate::recorder::{RecorderState, ScrubDirection, TransportState};
use crate::sector::SectorSource;

#[derive(Debug)]
pub enum PlaybackError {
    Audio(AudioError),
    InvalidTrack(usize),
    InvalidWample,
    RecordingActive,
}

impl fmt::Display for PlaybackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Audio(error) => write!(f, "{error}"),
            Self::InvalidTrack(track) => write!(f, "playback track {track} is out of range"),
            Self::InvalidWample => write!(f, "playback sample data is invalid"),
            Self::RecordingActive => write!(f, "track edits are disabled during a take"),
        }
    }
}

impl std::error::Error for PlaybackError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Audio(error) => Some(error),
            _ => None,
        }
    }
}

impl From<AudioError> for PlaybackError {
    fn from(value: AudioError) -> Self {
        Self::Audio(value)
    }
}

pub trait WampleSource: Send {
    fn tracks(&self) -> usize;

    fn bits(&self) -> u16;

    fn sample_rate(&self) -> u32;

    fn wamples(&self) -> u32;

    fn read_wample(&mut self, track: usize, wample: u32) -> Result<Vec<u8>, PlaybackError>;

    fn read_sample(&mut self, track: usize, wample: u32) -> Result<i32, PlaybackError> {
        let bits = self.bits();
        let bytes = self.read_wample(track, wample)?;
        decode_be_sample(&bytes, bits).ok_or(PlaybackError::InvalidWample)
    }

    fn read_frame_f32(
        &mut self,
        wample: u32,
        out: &mut [f32],
        scale: f32,
    ) -> Result<(), PlaybackError> {
        for (track, sample_slot) in out.iter_mut().enumerate() {
            let sample = self.read_sample(track, wample)?;
            *sample_slot = sample as f32 / scale;
        }
        Ok(())
    }

    fn set_track_slip(&mut self, _track: usize, _samples: i32) {}
}

pub const CAPTURE_BLOCK_WAMPLES: usize = 170;

/// Slowest scrub playback rate (fraction of normal speed) when a scrub starts.
pub const SCRUB_MIN_RATE: f64 = 0.1;
/// Fastest scrub playback rate reached once the wheel has been held long enough.
pub const SCRUB_MAX_RATE: f64 = 2.0;
/// Seconds a scrub stays at minimum speed before the ramp begins.
pub const SCRUB_RAMP_DELAY_SECONDS: f64 = 3.0;
/// Seconds after the delay to ramp from the minimum to the maximum rate.
pub const SCRUB_RAMP_HOLD_SECONDS: f64 = 3.0;

/// Scrubbable playback rate for a scrub held for `frames_held` output frames.
///
/// The rate stays at [`SCRUB_MIN_RATE`] for [`SCRUB_RAMP_DELAY_SECONDS`], then
/// ramps linearly to [`SCRUB_MAX_RATE`] over [`SCRUB_RAMP_HOLD_SECONDS`].
pub fn scrub_rate(frames_held: u64, sample_rate: u32) -> f64 {
    if sample_rate == 0 {
        return SCRUB_MIN_RATE;
    }
    let elapsed = frames_held as f64 / f64::from(sample_rate);
    let ramp_elapsed = (elapsed - SCRUB_RAMP_DELAY_SECONDS).max(0.0);
    let ramp = (ramp_elapsed / SCRUB_RAMP_HOLD_SECONDS).clamp(0.0, 1.0);
    SCRUB_MIN_RATE + (SCRUB_MAX_RATE - SCRUB_MIN_RATE) * ramp
}

/// Mutable scrub state kept by the renderer while STOP+REW/FFWD is held.
#[derive(Debug, Clone, Copy)]
struct ScrubRun {
    direction: ScrubDirection,
    frames_held: u64,
    position: f64,
}

impl ScrubRun {
    fn new(direction: ScrubDirection, position: u32) -> Self {
        Self {
            direction,
            frames_held: 0,
            position: f64::from(position),
        }
    }

    fn rate(&self, sample_rate: u32) -> f64 {
        scrub_rate(self.frames_held, sample_rate)
    }

    fn advance(&mut self, sample_rate: u32) {
        self.position += self.direction.sign() * self.rate(sample_rate);
        self.frames_held = self.frames_held.saturating_add(1);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapturedWample {
    pub wample: u32,
    pub track: usize,
    pub sample: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureEvent {
    Write(CapturedWample),
    Flush,
}

pub trait CaptureSink: Send {
    fn write(&mut self, wample: u32, track: usize, sample: i32);

    fn flush(&mut self) {}

    fn stage_locate_edit(&mut self, _index: usize, _wamples: u32) {}

    fn take_error(&mut self) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CaptureFrames {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

impl CaptureFrames {
    pub fn stereo(left: Vec<f32>, right: Vec<f32>) -> Self {
        Self { left, right }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordEvent {
    pub enabled: bool,
    pub wample: u32,
    pub sample_offset: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CrossfadeCurve {
    #[default]
    Linear,
    EqualPower,
}

pub fn crossfade_gain_table(curve: CrossfadeCurve, rate: u32) -> Vec<f32> {
    let length = (u64::from(rate.max(1)) / 50).max(2) as usize;
    let last = (length - 1) as f32;
    (0..length)
        .map(|index| {
            let progress = index as f32 / last;
            match curve {
                CrossfadeCurve::Linear => progress,
                CrossfadeCurve::EqualPower => progress.sqrt(),
            }
        })
        .collect()
}

struct SilentCaptureSink;

impl CaptureSink for SilentCaptureSink {
    fn write(&mut self, _wample: u32, _track: usize, _sample: i32) {}
}

#[derive(Default)]
struct CachedAudioBlock {
    index: Option<u32>,
    bytes: Vec<u8>,
    modified: bool,
}

#[derive(Clone, Copy)]
enum CacheRole {
    Previous,
    Current,
    Next,
}

struct AudioBlockRing {
    buffers: [CachedAudioBlock; 4],
    previous: usize,
    current: usize,
    next: usize,
    spare: usize,
}

impl AudioBlockRing {
    fn new() -> Self {
        Self {
            buffers: Default::default(),
            previous: 0,
            current: 1,
            next: 2,
            spare: 3,
        }
    }

    fn ensure_current(
        &mut self,
        audio: &SongAudio,
        source: &mut impl SectorSource,
        index: u32,
    ) -> Result<(), PlaybackError> {
        let blocks = audio.required_blocks();
        if index >= blocks {
            return Err(AudioError::BlockOutOfRange {
                block: index,
                blocks,
            }
            .into());
        }
        if self.buffers[self.current].index == Some(index) {
            return Ok(());
        }
        if self.buffers[self.next].index == Some(index) {
            self.shift_forward(audio, source, index);
            return Ok(());
        }
        if self.buffers[self.previous].index == Some(index) {
            self.shift_backward(audio, source, index);
            return Ok(());
        }
        self.reset(audio, source, index)
    }

    fn bytes_for(&self, index: u32) -> Option<&[u8]> {
        for slot in [self.previous, self.current, self.next] {
            let block = &self.buffers[slot];
            if block.index == Some(index) {
                return Some(&block.bytes);
            }
        }
        None
    }

    fn block_data(&self) -> &[u8] {
        &self.buffers[self.current].bytes
    }

    fn read_into_spare(
        &mut self,
        audio: &SongAudio,
        source: &mut impl SectorSource,
        index: u32,
    ) -> Result<(), PlaybackError> {
        audio.read_block_into(source, index, &mut self.buffers[self.spare].bytes)?;
        self.buffers[self.spare].index = Some(index);
        self.buffers[self.spare].modified = false;
        Ok(())
    }

    fn role_slot(&self, role: CacheRole) -> usize {
        match role {
            CacheRole::Previous => self.previous,
            CacheRole::Current => self.current,
            CacheRole::Next => self.next,
        }
    }

    fn set_role_slot(&mut self, role: CacheRole, slot: usize) {
        match role {
            CacheRole::Previous => self.previous = slot,
            CacheRole::Current => self.current = slot,
            CacheRole::Next => self.next = slot,
        }
    }

    fn assign_role(&mut self, role: CacheRole) {
        let old = self.role_slot(role);
        self.buffers[old].index = None;
        self.set_role_slot(role, self.spare);
        self.spare = old;
    }

    fn shift_forward(&mut self, audio: &SongAudio, source: &mut impl SectorSource, index: u32) {
        let old_previous = self.previous;
        self.buffers[old_previous].index = None;
        self.previous = self.current;
        self.current = self.next;
        self.next = old_previous;
        self.prefetch(audio, source, index.checked_add(1), CacheRole::Next);
    }

    fn shift_backward(&mut self, audio: &SongAudio, source: &mut impl SectorSource, index: u32) {
        let old_next = self.next;
        self.buffers[old_next].index = None;
        self.next = self.current;
        self.current = self.previous;
        self.previous = old_next;
        self.prefetch(audio, source, index.checked_sub(1), CacheRole::Previous);
    }

    fn reset(
        &mut self,
        audio: &SongAudio,
        source: &mut impl SectorSource,
        index: u32,
    ) -> Result<(), PlaybackError> {
        self.read_into_spare(audio, source, index)?;
        for role in [CacheRole::Previous, CacheRole::Current, CacheRole::Next] {
            let slot = self.role_slot(role);
            self.buffers[slot].index = None;
        }
        self.assign_role(CacheRole::Current);
        self.prefetch(audio, source, index.checked_sub(1), CacheRole::Previous);
        self.prefetch(audio, source, index.checked_add(1), CacheRole::Next);
        Ok(())
    }

    fn prefetch(
        &mut self,
        audio: &SongAudio,
        source: &mut impl SectorSource,
        index: Option<u32>,
        role: CacheRole,
    ) {
        let Some(index) = index else {
            return;
        };
        if index >= audio.required_blocks() {
            return;
        }
        if self.buffers[self.role_slot(role)].index == Some(index) {
            return;
        }
        if self.read_into_spare(audio, source, index).is_ok() {
            self.assign_role(role);
        }
    }
}

struct SongWampleSource<S = Box<dyn SectorSource>>
where
    S: SectorSource + 'static,
{
    audio: SongAudio,
    fst: WordSwapSource<S>,
    blocks: AudioBlockRing,
}

impl<S: SectorSource + 'static> SongWampleSource<S> {
    fn new(audio: SongAudio, fst: WordSwapSource<S>) -> Self {
        Self {
            audio,
            fst,
            blocks: AudioBlockRing::new(),
        }
    }

    fn block_position(&self, wample: u32) -> Result<(u32, u32), PlaybackError> {
        let wamples_per_block = self.audio.wamples_per_block();
        if wamples_per_block == 0 {
            return Err(PlaybackError::InvalidWample);
        }
        Ok((wample / wamples_per_block, wample % wamples_per_block))
    }
}

impl<S: SectorSource + 'static> WampleSource for SongWampleSource<S> {
    fn tracks(&self) -> usize {
        self.audio.logical_channels() as usize
    }

    fn bits(&self) -> u16 {
        self.audio.bits_per_sample()
    }

    fn sample_rate(&self) -> u32 {
        self.audio.song().effective_sample_rate()
    }

    fn wamples(&self) -> u32 {
        self.audio.song().wamples
    }

    fn set_track_slip(&mut self, track: usize, samples: i32) {
        let rate = self.audio.song().sample_rate;
        let Some(slot) = physical_track_slot(track, rate) else {
            return;
        };
        let song = self.audio.song_mut();
        if let Some(slip) = song.track_slips.get_mut(slot) {
            *slip = samples;
        }
        if rate >= 88_200
            && let Some(slip) = song.track_slips.get_mut(slot + 1)
        {
            *slip = samples;
        }
    }

    fn read_wample(&mut self, track: usize, wample: u32) -> Result<Vec<u8>, PlaybackError> {
        let sample = self.read_sample(track, wample)?;
        let mut bytes = vec![0u8; self.audio.bytes_per_sample()];
        if !encode_be_sample(sample, self.bits(), &mut bytes) {
            return Err(PlaybackError::InvalidWample);
        }
        Ok(bytes)
    }

    fn read_sample(&mut self, track: usize, wample: u32) -> Result<i32, PlaybackError> {
        let track_index = u32::try_from(track).map_err(|_| PlaybackError::InvalidTrack(track))?;
        let slip = i64::from(self.audio.song().track_slip(track));
        let shifted = i64::from(wample) + slip;
        if shifted < 0 {
            return Ok(0);
        }
        let Ok(shifted) = u32::try_from(shifted) else {
            return Ok(0);
        };
        let (block_index, within) = self.block_position(shifted)?;
        if shifted >= self.audio.song().wamples || block_index >= self.audio.required_blocks() {
            return Ok(0);
        }
        if slip == 0 {
            self.blocks
                .ensure_current(&self.audio, self.fst.inner_mut(), block_index)?;
        }
        if slip != 0 {
            let (base_block_index, _) = self.block_position(wample)?;
            if base_block_index < self.audio.required_blocks() {
                self.blocks
                    .ensure_current(&self.audio, self.fst.inner_mut(), base_block_index)?;
            }
        }
        if self.blocks.bytes_for(block_index).is_none() {
            self.blocks
                .ensure_current(&self.audio, self.fst.inner_mut(), block_index)?;
        }
        let bytes = self
            .blocks
            .bytes_for(block_index)
            .ok_or(PlaybackError::InvalidWample)?;
        let sample = self.audio.block_track_sample(bytes, track_index, within)?;
        decode_be_sample(sample, self.bits()).ok_or(PlaybackError::InvalidWample)
    }

    fn read_frame_f32(
        &mut self,
        wample: u32,
        out: &mut [f32],
        scale: f32,
    ) -> Result<(), PlaybackError> {
        if out.len() != self.tracks() {
            return Err(PlaybackError::InvalidWample);
        }
        let has_slip = self.audio.song().track_slips.iter().any(|slip| *slip != 0);
        if has_slip {
            for (track, sample_slot) in out.iter_mut().enumerate() {
                let sample = self.read_sample(track, wample)?;
                *sample_slot = sample as f32 / scale;
            }
            return Ok(());
        }
        let (block_index, within) = self.block_position(wample)?;
        if wample >= self.audio.song().wamples || block_index >= self.audio.required_blocks() {
            out.fill(0.0);
            return Ok(());
        }
        self.blocks
            .ensure_current(&self.audio, self.fst.inner_mut(), block_index)?;
        let block = self.blocks.block_data();
        let bits = self.bits();
        for (track, sample_slot) in out.iter_mut().enumerate() {
            let track_index =
                u32::try_from(track).map_err(|_| PlaybackError::InvalidTrack(track))?;
            let bytes = self
                .audio
                .block_track_sample(block, track_index, within)
                .map_err(|_| PlaybackError::InvalidWample)?;
            let sample = decode_be_sample(bytes, bits).ok_or(PlaybackError::InvalidWample)?;
            *sample_slot = sample as f32 / scale;
        }
        Ok(())
    }
}

struct SilentWampleSource;

impl WampleSource for SilentWampleSource {
    fn tracks(&self) -> usize {
        24
    }

    fn bits(&self) -> u16 {
        24
    }

    fn sample_rate(&self) -> u32 {
        48_000
    }

    fn wamples(&self) -> u32 {
        0
    }

    fn read_wample(&mut self, _track: usize, _wample: u32) -> Result<Vec<u8>, PlaybackError> {
        Ok(vec![0; 3])
    }

    fn read_sample(&mut self, _track: usize, _wample: u32) -> Result<i32, PlaybackError> {
        Ok(0)
    }
}

pub struct PlaybackRenderer {
    source: Box<dyn WampleSource>,
    recorder: RecorderState,
    mixer: MixerState,
    tracks: usize,
    sample_rate: u32,
    sample_scale: f32,
    frame_samples: Vec<f32>,
    meter_peaks: Vec<f32>,
    master_peaks: [f32; 2],
    capture_sink: Option<Box<dyn CaptureSink>>,
    capture_writer: Option<crate::realtime::CaptureWriter>,
    playback_ring: Option<crate::audio_frame_ring::AudioFrameConsumer>,
    playback_prefetcher: Option<crate::realtime::PlaybackPrefetcher>,
    playback_generation: u64,
    playback_error: Option<String>,
    capture_writes_since_flush: usize,
    capture_error: Option<String>,
    pending_record_event: Option<RecordEvent>,
    crossfade_table: Vec<f32>,
    capture_latency_wamples: u32,
    scrub: Option<ScrubRun>,
}

impl PlaybackRenderer {
    pub fn new(source: Box<dyn WampleSource>, recorder: RecorderState, mixer: MixerState) -> Self {
        Self::new_with_capture_sink(source, recorder, mixer, Box::new(SilentCaptureSink))
    }

    pub fn new_with_capture_sink(
        source: Box<dyn WampleSource>,
        recorder: RecorderState,
        mixer: MixerState,
        capture_sink: Box<dyn CaptureSink>,
    ) -> Self {
        let tracks = source.tracks();
        let bits = source.bits();
        let sample_rate = source.sample_rate();
        let sample_scale = 2f32.powi(i32::from(bits) - 1);
        let frame_samples = vec![0.0; tracks];
        let meter_peaks = vec![0.0; tracks];
        let crossfade_table = crossfade_gain_table(CrossfadeCurve::Linear, sample_rate);
        Self {
            source,
            recorder,
            mixer,
            tracks,
            sample_rate,
            sample_scale,
            frame_samples,
            meter_peaks,
            master_peaks: [0.0, 0.0],
            capture_sink: Some(capture_sink),
            capture_writer: None,
            playback_ring: None,
            playback_prefetcher: None,
            playback_generation: 0,
            playback_error: None,
            capture_writes_since_flush: 0,
            capture_error: None,
            pending_record_event: None,
            crossfade_table,
            capture_latency_wamples: 0,
            scrub: None,
        }
    }

    pub fn open(image: &Path, project: usize, song: usize) -> Result<Self, PlaybackError> {
        let (audio, fst) = SongAudio::open(image, project, song)?;
        Ok(Self::from_song_audio(audio, fst))
    }

    /// Open a song from an existing sector source, such as a forked undo stack.
    pub fn open_with_source<S: SectorSource + 'static>(
        source: S,
        project: usize,
        song: usize,
    ) -> Result<Self, PlaybackError> {
        let (audio, fst) = SongAudio::open_with_source(source, project, song)?;
        Ok(Self::from_song_audio(audio, fst))
    }

    fn from_song_audio<S: SectorSource + 'static>(
        audio: SongAudio,
        fst: WordSwapSource<S>,
    ) -> Self {
        let entry = audio.song().clone();
        let output_rate = entry.effective_sample_rate();
        let tracks = audio.logical_channels() as usize;
        let mut recorder = RecorderState::new(tracks, output_rate);
        recorder.set_song_length(entry.wamples);
        Self::new(
            Box::new(SongWampleSource::new(audio, fst)),
            recorder,
            MixerState::new(24, output_rate),
        )
    }

    pub fn idle() -> Self {
        Self::new(
            Box::new(SilentWampleSource),
            RecorderState::new(24, 48_000),
            MixerState::new(24, 48_000),
        )
    }

    pub fn enable_playback_prefetch(&mut self, capacity_frames: usize) {
        self.playback_ring = None;
        self.playback_prefetcher = None;
        self.playback_error = None;
        self.playback_generation = self.playback_generation.wrapping_add(1);
        let Some(ring) =
            crate::audio_frame_ring::AudioFrameRing::try_new(capacity_frames.max(2), self.tracks)
        else {
            return;
        };
        let (producer, consumer) = ring.split();
        let source = std::mem::replace(&mut self.source, Box::new(SilentWampleSource));
        let start = self.recorder.position_wample;
        let prefetcher =
            if self.recorder.loop_enabled && self.recorder.loop_start < self.recorder.loop_end {
                crate::realtime::PlaybackPrefetcher::spawn_looping(
                    source,
                    producer,
                    start,
                    self.playback_generation,
                    self.recorder.loop_start,
                    self.recorder.loop_end,
                )
            } else {
                crate::realtime::PlaybackPrefetcher::spawn(
                    source,
                    producer,
                    start,
                    self.playback_generation,
                )
            };
        self.playback_ring = Some(consumer);
        self.playback_prefetcher = Some(prefetcher);
    }

    pub fn playback_underruns(&self) -> u64 {
        self.playback_ring
            .as_ref()
            .map(|r| r.stats().underruns)
            .unwrap_or(0)
    }

    pub fn take_playback_error(&mut self) -> Option<String> {
        self.playback_error.take().or_else(|| {
            self.playback_prefetcher
                .as_ref()
                .and_then(|p| p.take_error())
        })
    }

    pub fn playback_error(&self) -> Option<&str> {
        self.playback_error.as_deref()
    }

    pub fn output_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn recorder(&self) -> RecorderState {
        self.recorder.clone()
    }

    pub fn track_count(&self) -> usize {
        self.tracks
    }

    pub fn set_track_slip(&mut self, track: usize, samples: i32) {
        self.source.set_track_slip(track, samples);
    }

    pub fn set_track_slip_checked(
        &mut self,
        track: usize,
        samples: i32,
    ) -> Result<(), PlaybackError> {
        if self.recorder.recording || self.recorder.record_ready {
            return Err(PlaybackError::RecordingActive);
        }
        self.set_track_slip(track, samples);
        Ok(())
    }

    pub fn mixer_mut(&mut self) -> &mut MixerState {
        &mut self.mixer
    }

    pub fn set_capture_sink(&mut self, sink: Box<dyn CaptureSink>) {
        self.drain_capture();
        self.capture_writer = None;
        self.capture_sink = Some(sink);
        self.capture_writes_since_flush = 0;
    }

    pub fn set_capture_sink_with_writer(
        &mut self,
        sink: Box<dyn CaptureSink>,
        writer: crate::realtime::CaptureWriter,
    ) {
        self.drain_capture();
        self.capture_sink = Some(sink);
        self.capture_writer = Some(writer);
        self.capture_writes_since_flush = 0;
    }

    /// Round-trip latency, in wamples, between the transport playhead and the
    /// input samples delivered by the audio backend.
    pub fn set_capture_latency_wamples(&mut self, wamples: u32) {
        self.capture_latency_wamples = wamples;
    }

    pub fn capture_latency_wamples(&self) -> u32 {
        self.capture_latency_wamples
    }

    pub fn stage_locate_edit(&mut self, index: usize, wamples: u32) {
        if let Some(sink) = &mut self.capture_sink {
            sink.stage_locate_edit(index, wamples);
        }
    }

    pub fn take_capture_sink_error(&mut self) -> Option<String> {
        if let Some(error) = self.capture_error.take() {
            return Some(error);
        }
        if let Some(writer) = &self.capture_writer
            && let Some(error) = writer.take_error()
        {
            return Some(error);
        }
        self.capture_sink.as_mut()?.take_error()
    }

    pub fn stop_capture_writer(&mut self) {
        if let Some(mut writer) = self.capture_writer.take() {
            let _ = writer.flush_and_wait();
            let _ = writer.stop();
            if let Some(error) = writer.take_error() {
                self.capture_error.get_or_insert(error);
            }
        }
    }

    pub fn queue_record_event(&mut self, event: RecordEvent) {
        self.pending_record_event = Some(event);
    }

    pub fn meter_peaks(&self) -> Vec<f32> {
        self.meter_peaks.clone()
    }

    pub fn monitor_input_peaks(&mut self, frames: usize, input: &CaptureFrames) {
        self.meter_peaks.fill(0.0);
        self.master_peaks = [0.0, 0.0];
        for frame in 0..frames {
            for track in 0..self.tracks {
                if !self.recorder.is_track_monitoring_input(track) {
                    continue;
                }
                let value = self.input_value(track, frame, input);
                accumulate_peak(&mut self.meter_peaks, track, value);
            }
        }
    }

    #[cfg(jack)]
    fn jack_input_value(&self, request: &JackRenderRequest, track: usize, frame: usize) -> f32 {
        if request.all_input {
            return request
                .inputs
                .get(track)
                .and_then(|buffer| buffer.get(frame))
                .copied()
                .unwrap_or(0.0);
        }
        match self.recorder.input_source_for_track(track) {
            crate::recorder::TrackInputSource::StereoLeft => request
                .inputs
                .first()
                .and_then(|buffer| buffer.get(frame))
                .copied()
                .unwrap_or(0.0),
            crate::recorder::TrackInputSource::StereoRight => request
                .inputs
                .get(1)
                .and_then(|buffer| buffer.get(frame))
                .copied()
                .unwrap_or(0.0),
            crate::recorder::TrackInputSource::StereoMix => {
                let left = request
                    .inputs
                    .first()
                    .and_then(|buffer| buffer.get(frame))
                    .copied()
                    .unwrap_or(0.0);
                let right = request
                    .inputs
                    .get(1)
                    .and_then(|buffer| buffer.get(frame))
                    .copied()
                    .unwrap_or(0.0);
                (left + right) * 0.5
            }
            crate::recorder::TrackInputSource::JackPort(index) => request
                .inputs
                .get(index)
                .and_then(|buffer| buffer.get(frame))
                .copied()
                .unwrap_or(0.0),
            crate::recorder::TrackInputSource::None => 0.0,
        }
    }

    #[cfg(jack)]
    fn monitor_jack_input_peaks(&mut self, request: &JackRenderRequest, frames: usize) {
        self.meter_peaks.fill(0.0);
        self.master_peaks = [0.0, 0.0];
        for track in 0..self.tracks {
            if !self.recorder.is_track_monitoring_input(track) {
                continue;
            }
            for frame in 0..frames {
                let value = self.jack_input_value(request, track, frame);
                accumulate_peak(&mut self.meter_peaks, track, value);
            }
        }
    }

    pub fn master_peaks(&self) -> [f32; 2] {
        self.master_peaks
    }

    pub fn mixer_channel_peaks(&self) -> Vec<f32> {
        self.mixer.channels.iter().map(|c| c.peak).collect()
    }

    pub fn set_recorder_state(&mut self, state: RecorderState) {
        let take_ended = self.recorder.recording
            && !state.recording
            && state.transport != crate::recorder::TransportState::Playing;
        let seeked = state.position_wample != self.recorder.position_wample
            || state.transport != self.recorder.transport
            || state.loop_enabled != self.recorder.loop_enabled
            || state.loop_start != self.recorder.loop_start
            || state.loop_end != self.recorder.loop_end;
        self.recorder = state;
        if seeked {
            self.playback_generation = self.playback_generation.wrapping_add(1);
            if let Some(ring) = &mut self.playback_ring {
                ring.clear();
            }
            if let Some(prefetcher) = &self.playback_prefetcher {
                if self.recorder.loop_enabled && self.recorder.loop_start < self.recorder.loop_end {
                    prefetcher.seek_looping(
                        self.recorder.position_wample,
                        self.playback_generation,
                        self.recorder.loop_start,
                        self.recorder.loop_end,
                    );
                } else {
                    prefetcher.seek(self.recorder.position_wample, self.playback_generation);
                }
            }
        }
        if take_ended {
            self.flush_capture();
        }
        if self.capture_error.is_some() || self.playback_error.is_some() {
            self.recorder.stop();
        }
    }

    /// Begin a stop+REW/FFWD scrub from the current playhead position.
    ///
    /// The rate starts at [`SCRUB_MIN_RATE`] and ramps up while the button is
    /// held. Calling this while already scrubbing changes direction without
    /// restarting the ramp.
    pub fn start_scrub(&mut self, direction: ScrubDirection) {
        self.recorder.scrub_start();
        match &mut self.scrub {
            Some(scrub) => scrub.direction = direction,
            None => {
                self.scrub = Some(ScrubRun::new(direction, self.recorder.position_wample));
            }
        }
    }

    /// Stop scrubbing and return the transport to stopped.
    pub fn stop_scrub(&mut self) {
        self.scrub = None;
        self.recorder.scrub_stop();
    }

    /// Whether a scrub burst is currently active.
    pub fn is_scrubbing(&self) -> bool {
        self.scrub.is_some()
    }

    pub fn render_capture(
        &mut self,
        frames: usize,
        output: &mut [f32],
        input: &CaptureFrames,
    ) -> usize {
        let frames = frames.min(output.len() / 2);
        let rendered = self.render_capture_frames(
            frames,
            input,
            true,
            |_, _| {},
            |frame, _, left, right| {
                output[frame * 2] = left;
                output[frame * 2 + 1] = right;
            },
        );
        if rendered < frames {
            output[rendered * 2..frames * 2].fill(0.0);
        }
        rendered
    }

    fn render_capture_frames<F, G>(
        &mut self,
        frames: usize,
        input: &CaptureFrames,
        meter_input: bool,
        mut override_samples: G,
        mut emit: F,
    ) -> usize
    where
        F: FnMut(usize, &[f32], f32, f32),
        G: FnMut(usize, &mut [f32]),
    {
        self.meter_peaks.fill(0.0);
        self.mixer.clear_peaks();
        let buffer_start = self.recorder.position_wample;
        let mut rendered = 0;
        while rendered < frames {
            if self.recorder.transport != crate::recorder::TransportState::Playing {
                break;
            }
            self.apply_record_event(rendered, buffer_start);
            let position = self.recorder.position_wample;
            if !self.recorder.recording && position >= self.recorder.song_wamples {
                self.recorder.stop();
                break;
            }
            if !self.read_frame(position) {
                if self.playback_error.is_some() {
                    self.recorder.stop();
                    break;
                }
                self.frame_samples.fill(0.0);
            }
            self.meter_disk_samples(true);
            self.apply_capture_input(position, rendered, input, meter_input);
            override_samples(rendered, &mut self.frame_samples);
            let (left, right) = self.mixer.mix_frame(&self.frame_samples);
            emit(rendered, &self.frame_samples, left, right);
            self.recorder.advance(1);
            if (position as usize + 1).is_multiple_of(CAPTURE_BLOCK_WAMPLES) && self.flush_capture()
            {
                self.recorder.stop();
                break;
            }
            rendered += 1;
        }
        if self.recorder.transport != crate::recorder::TransportState::Playing
            && self.flush_capture()
        {
            self.recorder.stop();
        }
        self.master_peaks = [
            self.mixer.master_peak_left(),
            self.mixer.master_peak_right(),
        ];
        rendered
    }

    fn apply_record_event(&mut self, rendered: usize, buffer_start: u32) {
        let Some(event) = self.pending_record_event else {
            return;
        };
        if rendered != event.sample_offset || buffer_start != event.wample {
            return;
        }
        let _ = self.recorder.set_record(event.enabled);
        self.pending_record_event = None;
    }

    fn apply_capture_input(
        &mut self,
        position: u32,
        frame: usize,
        input: &CaptureFrames,
        meter_input: bool,
    ) {
        let monitor_gain = self.capture_gain(position);
        let write = if self.recorder.recording
            && !self.recorder.rehearsal
            && self.capture_error.is_none()
        {
            self.capture_write_position(position)
                .map(|write_position| (write_position, self.capture_gain(write_position)))
        } else {
            None
        };
        for track in 0..self.tracks {
            if !self.recorder.is_track_monitoring_input(track) {
                continue;
            }
            let value = self.input_value(track, frame, input);
            self.frame_samples[track] = value * monitor_gain;
            if meter_input {
                accumulate_peak(&mut self.meter_peaks, track, value);
            }
            let Some((write_position, capture_gain)) = write else {
                continue;
            };
            let sample = input_sample_to_i24(InputSample::F32(value * capture_gain));
            if let Some(sink) = &mut self.capture_sink {
                sink.write(write_position, track, sample);
            }
            self.capture_writes_since_flush += 1;
        }
    }

    fn capture_write_position(&self, position: u32) -> Option<u32> {
        let write_position = position.checked_sub(self.capture_latency_wamples)?;
        (write_position >= self.recorder.punch_in_wample).then_some(write_position)
    }

    fn capture_gain(&self, position: u32) -> f32 {
        if !self.recorder.recording || self.crossfade_table.len() < 2 {
            return 1.0;
        }
        if self.recorder.auto_rec || self.recorder.rehearsal {
            let fade_len = self.crossfade_table.len() - 1;
            let since_in = position.saturating_sub(self.recorder.punch_in_wample) as usize;
            if since_in < fade_len {
                return self.crossfade_table[since_in];
            }
            let until_out = self.recorder.punch_out_wample.saturating_sub(position) as usize;
            if until_out < fade_len {
                return self.crossfade_table[until_out];
            }
        }
        1.0
    }

    fn input_value(&self, track: usize, frame: usize, input: &CaptureFrames) -> f32 {
        let buffer = match self.recorder.input_source_for_track(track) {
            crate::recorder::TrackInputSource::StereoLeft => &input.left,
            crate::recorder::TrackInputSource::StereoRight => &input.right,
            crate::recorder::TrackInputSource::StereoMix => {
                let left = input.left.get(frame).copied().unwrap_or(0.0);
                let right = input.right.get(frame).copied().unwrap_or(0.0);
                return (left + right) * 0.5;
            }
            crate::recorder::TrackInputSource::JackPort(0) => &input.left,
            crate::recorder::TrackInputSource::JackPort(1) => &input.right,
            _ => return 0.0,
        };
        buffer.get(frame).copied().unwrap_or(0.0)
    }

    fn flush_capture(&mut self) -> bool {
        self.flush_capture_inner(false)
    }

    fn flush_capture_inner(&mut self, force: bool) -> bool {
        if !force && self.capture_writes_since_flush == 0 && self.capture_error.is_none() {
            if let Some(writer) = &self.capture_writer
                && let Some(error) = writer.take_error()
            {
                self.capture_error.get_or_insert(error);
            }
            return self.capture_error.is_some();
        }
        if let Some(sink) = &mut self.capture_sink {
            sink.flush();
            if let Some(error) = sink.take_error() {
                self.capture_error.get_or_insert(error);
            }
        }
        if force {
            if let Some(writer) = &self.capture_writer {
                let _ = writer.flush_and_wait();
                if let Some(error) = writer.take_error() {
                    self.capture_error.get_or_insert(error);
                }
            }
        } else if let Some(writer) = &self.capture_writer
            && let Some(error) = writer.take_error()
        {
            self.capture_error.get_or_insert(error);
        }
        self.capture_writes_since_flush = 0;
        self.capture_error.is_some()
    }

    pub fn drain_capture(&mut self) {
        let _ = self.flush_capture_inner(true);
        if let Some(writer) = &self.capture_writer {
            let _ = writer.flush_and_wait();
            if let Some(error) = writer.take_error() {
                self.capture_error.get_or_insert(error);
            }
        }
    }

    pub fn set_mixer(&mut self, mixer: MixerState) {
        let channel_peaks = self.mixer_channel_peaks();
        let master_peaks = [
            self.mixer.master_peak_left(),
            self.mixer.master_peak_right(),
        ];
        self.mixer = mixer;
        self.restore_mixer_peaks(&channel_peaks, master_peaks);
    }

    fn restore_mixer_peaks(&mut self, channel_peaks: &[f32], master_peaks: [f32; 2]) {
        for (channel, peak) in self.mixer.channels.iter_mut().zip(channel_peaks) {
            channel.peak = *peak;
        }
        self.mixer.master_peak_left = master_peaks[0];
        self.mixer.master_peak_right = master_peaks[1];
    }

    fn read_frame(&mut self, position: u32) -> bool {
        if self.playback_ring.is_some() {
            return self.read_frame_from_ring(position);
        }
        self.frame_samples.clear();
        for track in 0..self.tracks {
            let Ok(sample) = self.source.read_sample(track, position) else {
                return false;
            };
            let value = sample as f32 / self.sample_scale;
            self.frame_samples.push(value);
        }
        self.frame_samples.len() == self.tracks
    }

    fn read_frame_from_ring(&mut self, position: u32) -> bool {
        self.frame_samples.resize(self.tracks, 0.0);
        let Some(ring) = &mut self.playback_ring else {
            return false;
        };
        let mut wample = 0u32;
        let mut generation = 0u64;
        for _ in 0..32 {
            if !ring.try_pop_frame(&mut wample, &mut generation, &mut self.frame_samples) {
                if let Some(prefetcher) = &self.playback_prefetcher
                    && let Some(err) = prefetcher.take_error()
                {
                    self.playback_error.get_or_insert(err);
                    return false;
                }
                self.playback_error = Some("HD_IS_TOO_SLOW".to_owned());
                return false;
            }
            if generation != self.playback_generation {
                continue;
            }
            if wample == position {
                return true;
            }
            if wample < position {
                continue;
            }
            if let Some(prefetcher) = &self.playback_prefetcher {
                prefetcher.seek(position, self.playback_generation);
            }
            return false;
        }
        if let Some(prefetcher) = &self.playback_prefetcher
            && let Some(err) = prefetcher.take_error()
        {
            self.playback_error.get_or_insert(err);
        }
        false
    }

    /// Read an interpolated frame at fractional wample `position` for scrubbing.
    fn read_scrub_frame(&mut self, position: f64) -> bool {
        let last = self.source.wamples().saturating_sub(1);
        let base = (position.floor().max(0.0) as u32).min(last);
        let frac = (position - f64::from(base)).clamp(0.0, 1.0) as f32;
        let next = base.saturating_add(1).min(last);
        self.frame_samples.clear();
        for track in 0..self.tracks {
            let Ok(current) = self.source.read_sample(track, base) else {
                return false;
            };
            let Ok(following) = self.source.read_sample(track, next) else {
                return false;
            };
            let value =
                (current as f32 * (1.0 - frac) + following as f32 * frac) / self.sample_scale;
            self.frame_samples.push(value);
        }
        self.frame_samples.len() == self.tracks
    }

    /// Emit scrubbed frames through `emit`, advancing the variable-rate cursor.
    fn render_scrub_frames<F>(&mut self, frames: usize, rendered: &mut usize, mut emit: F) -> usize
    where
        F: FnMut(usize, &[f32], f32, f32),
    {
        let Some(mut scrub) = self.scrub.take() else {
            return 0;
        };
        let start = *rendered;
        let song = self.recorder.song_wamples as f64;
        while *rendered < frames {
            let position = scrub.position;
            let in_range = position >= 0.0 && position < song;
            if in_range && self.read_scrub_frame(position) {
                // frame_samples holds the interpolated frame
            } else {
                self.frame_samples.fill(0.0);
            }
            self.meter_disk_samples(false);
            let (left, right) = self.mixer.mix_frame(&self.frame_samples);
            emit(*rendered, &self.frame_samples, left, right);
            scrub.advance(self.sample_rate);
            *rendered += 1;
        }
        self.recorder.position_wample = scrub.position.round().clamp(0.0, song) as u32;
        self.scrub = Some(scrub);
        *rendered - start
    }

    fn meter_disk_samples(&mut self, skip_monitored: bool) {
        for (track, value) in self.frame_samples.iter().enumerate() {
            if skip_monitored && self.recorder.is_track_monitoring_input(track) {
                continue;
            }
            accumulate_peak(&mut self.meter_peaks, track, *value);
        }
    }
}

impl AudioSource for PlaybackRenderer {
    fn set_capture_latency_wamples(&mut self, wamples: u32) {
        self.capture_latency_wamples = wamples;
    }

    #[cfg(jack)]
    fn all_input(&self) -> bool {
        self.recorder.all_input
    }

    fn render_with_input(&mut self, frames: usize, input: &[f32], output: &mut [f32]) -> usize {
        let frames = frames.min(output.len() / 2);
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        for frame in 0..frames {
            let base = frame * 2;
            left.push(input.get(base).copied().unwrap_or(0.0));
            right.push(input.get(base + 1).copied().unwrap_or(0.0));
        }
        let capture = CaptureFrames::stereo(left, right);
        if self.recorder.transport == TransportState::Scrubbing {
            self.meter_peaks.fill(0.0);
            self.mixer.clear_peaks();
            let mut rendered = 0;
            self.render_scrub_frames(frames, &mut rendered, |frame, _samples, left, right| {
                output[frame * 2] = left;
                output[frame * 2 + 1] = right;
            });
            if rendered < frames {
                output[rendered * 2..frames * 2].fill(0.0);
            }
            self.master_peaks = [
                self.mixer.master_peak_left(),
                self.mixer.master_peak_right(),
            ];
            return rendered;
        }
        if self.recorder.transport != TransportState::Playing || self.capture_error.is_some() {
            self.monitor_input_peaks(frames, &capture);
            output[..frames * 2].fill(0.0);
            return 0;
        }
        self.render_capture(frames, output, &capture)
    }

    fn render(&mut self, frames: usize, output: &mut [f32]) -> usize {
        let frames = frames.min(output.len() / 2);
        self.meter_peaks.fill(0.0);
        self.mixer.clear_peaks();
        let mut rendered = 0;

        self.render_scrub_frames(frames, &mut rendered, |frame, _samples, left, right| {
            output[frame * 2] = left;
            output[frame * 2 + 1] = right;
        });
        let scrubbed = rendered;

        while rendered < frames {
            if self.recorder.transport != crate::recorder::TransportState::Playing {
                if scrubbed == 0 {
                    self.meter_peaks.fill(0.0);
                    self.master_peaks = [0.0, 0.0];
                }
                break;
            }
            let position = self.recorder.position_wample;
            if position >= self.recorder.song_wamples {
                self.recorder.stop();
                break;
            }

            if !self.read_frame(position) {
                if self.playback_error.is_some() {
                    self.recorder.stop();
                    break;
                }
                self.frame_samples.fill(0.0);
            }
            self.meter_disk_samples(false);
            let (left, right) = self.mixer.mix_frame(&self.frame_samples);
            output[rendered * 2] = left;
            output[rendered * 2 + 1] = right;
            self.recorder.advance(1);
            rendered += 1;
        }

        if rendered < frames {
            output[rendered * 2..frames * 2].fill(0.0);
        }
        self.master_peaks = [
            self.mixer.master_peak_left(),
            self.mixer.master_peak_right(),
        ];
        rendered
    }

    #[cfg(jack)]
    fn render_jack(&mut self, request: &JackRenderRequest, outputs: &mut [&mut [f32]]) -> usize {
        let frames = request
            .frames
            .min(outputs.first().map_or(0, |buffer| buffer.len()));
        self.master_peaks = [0.0, 0.0];
        for buffer in outputs.iter_mut() {
            buffer.fill(0.0);
        }
        if self.scrub.is_some() {
            self.meter_peaks.fill(0.0);
            self.mixer.clear_peaks();
            let mut rendered = 0;
            self.render_scrub_frames(frames, &mut rendered, |frame, samples, left, right| {
                for (index, sample) in samples.iter().enumerate() {
                    set_channel(outputs, index, frame, *sample);
                }
                set_channel(outputs, JACK_TRACK_PORTS, frame, left);
                set_channel(outputs, JACK_TRACK_PORTS + 1, frame, right);
            });
            self.master_peaks = [
                self.mixer.master_peak_left(),
                self.mixer.master_peak_right(),
            ];
            return rendered;
        }
        if self.capture_error.is_some() || !request.playing {
            self.recorder.stop();
            if self.flush_capture() {
                self.recorder.stop();
            }
            self.monitor_jack_input_peaks(request, frames);
            return 0;
        }
        self.recorder.play();
        if !(self.recorder.loop_enabled && self.recorder.loop_start < self.recorder.loop_end) {
            self.recorder.seek(request.transport_frame);
        }
        let capture = jack_capture_frames(request, frames);
        let rendered = self.render_capture_frames(
            frames,
            &capture,
            !request.all_input,
            |frame, samples| {
                if request.all_input {
                    for (index, sample) in samples.iter_mut().enumerate() {
                        let value = request
                            .inputs
                            .get(index)
                            .and_then(|buffer| buffer.get(frame))
                            .copied()
                            .unwrap_or(*sample);
                        *sample = value;
                    }
                }
            },
            |frame, samples, left, right| {
                for (index, sample) in samples.iter().enumerate() {
                    set_channel(outputs, index, frame, *sample);
                }
                set_channel(outputs, JACK_TRACK_PORTS, frame, left);
                set_channel(outputs, JACK_TRACK_PORTS + 1, frame, right);
            },
        );
        if request.all_input {
            self.meter_peaks.fill(0.0);
            for (index, buffer) in request.inputs.iter().take(JACK_TRACK_PORTS).enumerate() {
                for value in buffer.iter().take(rendered) {
                    accumulate_peak(&mut self.meter_peaks, index, *value);
                }
            }
        }
        rendered
    }
}

#[cfg(jack)]
fn jack_capture_frames(request: &JackRenderRequest, frames: usize) -> CaptureFrames {
    let left = (0..frames)
        .map(|frame| {
            request
                .inputs
                .first()
                .and_then(|buffer| buffer.get(frame))
                .copied()
                .unwrap_or(0.0)
        })
        .collect();
    let right = (0..frames)
        .map(|frame| {
            request
                .inputs
                .get(1)
                .and_then(|buffer| buffer.get(frame))
                .copied()
                .unwrap_or(0.0)
        })
        .collect();
    CaptureFrames::stereo(left, right)
}

fn accumulate_peak(peaks: &mut [f32], track: usize, value: f32) {
    if let Some(peak) = peaks.get_mut(track) {
        *peak = (*peak).max(value.abs());
    }
}

#[cfg(jack)]
fn set_channel(channels: &mut [&mut [f32]], channel: usize, frame: usize, value: f32) {
    if let Some(buffer) = channels.get_mut(channel)
        && let Some(sample) = buffer.get_mut(frame)
    {
        *sample = value;
    }
}

pub type SharedPlaybackSource = Arc<Mutex<dyn AudioSource>>;

#[cfg(test)]
#[path = "playback/tests.rs"]
mod tests;
