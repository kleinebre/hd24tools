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
use crate::recorder::RecorderState;
use crate::sector::SectorSource;

#[derive(Debug)]
pub enum PlaybackError {
    Audio(AudioError),
    InvalidTrack(usize),
    InvalidWample,
}

impl fmt::Display for PlaybackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Audio(error) => write!(f, "{error}"),
            Self::InvalidTrack(track) => write!(f, "playback track {track} is out of range"),
            Self::InvalidWample => write!(f, "playback sample data is invalid"),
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

    fn set_track_slip(&mut self, _track: usize, _samples: i32) {}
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

struct SongWampleSource {
    audio: SongAudio,
    fst: WordSwapSource<Box<dyn SectorSource>>,
    blocks: AudioBlockRing,
}

impl SongWampleSource {
    fn new(audio: SongAudio, fst: WordSwapSource<Box<dyn SectorSource>>) -> Self {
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

impl WampleSource for SongWampleSource {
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
    sample_scale: f32,
    frame_samples: Vec<f32>,
    meter_peaks: Vec<f32>,
    master_peaks: [f32; 2],
}

impl PlaybackRenderer {
    pub fn new(source: Box<dyn WampleSource>, recorder: RecorderState, mixer: MixerState) -> Self {
        let tracks = source.tracks();
        let sample_scale = 2f32.powi(i32::from(source.bits()) - 1);
        let frame_samples = vec![0.0; tracks];
        let meter_peaks = vec![0.0; tracks];
        Self {
            source,
            recorder,
            mixer,
            tracks,
            sample_scale,
            frame_samples,
            meter_peaks,
            master_peaks: [0.0, 0.0],
        }
    }

    pub fn open(image: &Path, project: usize, song: usize) -> Result<Self, PlaybackError> {
        let (audio, fst) = SongAudio::open(image, project, song)?;
        let entry = audio.song().clone();
        let output_rate = entry.effective_sample_rate();
        let tracks = audio.logical_channels() as usize;
        let mut recorder = RecorderState::new(tracks, output_rate);
        recorder.set_song_length(entry.wamples);
        Ok(Self::new(
            Box::new(SongWampleSource::new(audio, fst)),
            recorder,
            MixerState::new(24, output_rate),
        ))
    }

    pub fn idle() -> Self {
        Self::new(
            Box::new(SilentWampleSource),
            RecorderState::new(24, 48_000),
            MixerState::new(24, 48_000),
        )
    }

    pub fn output_rate(&self) -> u32 {
        self.source.sample_rate()
    }

    pub fn recorder(&self) -> RecorderState {
        self.recorder.clone()
    }

    pub fn track_count(&self) -> usize {
        self.source.tracks()
    }

    pub fn set_track_slip(&mut self, track: usize, samples: i32) {
        self.source.set_track_slip(track, samples);
    }

    pub fn meter_peaks(&self) -> Vec<f32> {
        self.meter_peaks.clone()
    }

    pub fn master_peaks(&self) -> [f32; 2] {
        self.master_peaks
    }

    pub fn mixer_channel_peaks(&self) -> Vec<f32> {
        self.mixer.channels.iter().map(|c| c.peak).collect()
    }

    pub fn set_recorder_state(&mut self, state: RecorderState) {
        self.recorder = state;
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
        self.frame_samples.clear();
        for track in 0..self.tracks {
            let Ok(sample) = self.source.read_sample(track, position) else {
                return false;
            };
            let value = sample as f32 / self.sample_scale;
            let amplitude = value.abs();
            if let Some(peak) = self.meter_peaks.get_mut(track) {
                *peak = (*peak).max(amplitude);
            }
            self.frame_samples.push(value);
        }
        self.frame_samples.len() == self.tracks
    }
}

impl AudioSource for PlaybackRenderer {
    #[cfg(jack)]
    fn all_input(&self) -> bool {
        self.recorder.all_input
    }

    fn render(&mut self, frames: usize, output: &mut [f32]) -> usize {
        let frames = frames.min(output.len() / 2);
        self.meter_peaks.fill(0.0);
        self.mixer.clear_peaks();
        let mut rendered = 0;

        while rendered < frames {
            if self.recorder.transport != crate::recorder::TransportState::Playing {
                self.meter_peaks.fill(0.0);
                self.master_peaks = [0.0, 0.0];
                break;
            }
            let position = self.recorder.position_wample;
            if position >= self.recorder.song_wamples {
                self.recorder.stop();
                break;
            }

            if !self.read_frame(position) {
                break;
            }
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
    fn render_jack(&mut self, request: &JackRenderRequest, outputs: &mut [Vec<f32>]) -> usize {
        let frames = request
            .frames
            .min(outputs.iter().map(Vec::len).min().unwrap_or(0));
        self.meter_peaks.fill(0.0);
        self.mixer.clear_peaks();
        self.master_peaks = [0.0, 0.0];
        for buffer in outputs.iter_mut() {
            buffer.fill(0.0);
        }
        if !request.playing {
            self.recorder.stop();
            return 0;
        }
        self.recorder.play();
        self.recorder.seek(request.transport_frame);
        let mut rendered = 0;
        while rendered < frames {
            let position = self.recorder.position_wample;
            if position >= self.recorder.song_wamples {
                self.recorder.stop();
                break;
            }
            if !self.read_frame(position) {
                break;
            }
            let mut monitored = self.frame_samples.clone();
            if request.all_input {
                for (index, sample) in monitored.iter_mut().enumerate() {
                    *sample = request
                        .inputs
                        .get(index)
                        .and_then(|buffer| buffer.get(rendered))
                        .copied()
                        .unwrap_or(0.0);
                    if let Some(peak) = self.meter_peaks.get_mut(index) {
                        *peak = (*peak).max(sample.abs());
                    }
                }
            }
            for (index, sample) in self.frame_samples.iter().enumerate() {
                let value = if request.all_input {
                    monitored.get(index).copied().unwrap_or(0.0)
                } else {
                    *sample
                };
                set_channel(outputs, index, rendered, value);
            }
            let (left, right) = self.mixer.mix_frame(&monitored);
            set_channel(outputs, JACK_TRACK_PORTS, rendered, left);
            set_channel(outputs, JACK_TRACK_PORTS + 1, rendered, right);
            self.recorder.advance(1);
            rendered += 1;
        }
        self.master_peaks = [
            self.mixer.master_peak_left(),
            self.mixer.master_peak_right(),
        ];
        rendered
    }
}

#[cfg(jack)]
fn set_channel(channels: &mut [Vec<f32>], channel: usize, frame: usize, value: f32) {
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
