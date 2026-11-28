use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::audio::{AudioError, SongAudio};
use crate::audio_backend::AudioSource;
#[cfg(jack)]
use crate::audio_backend::{JACK_TRACK_PORTS, JackRenderRequest};
use crate::fst::WordSwapSource;
use crate::mixer::MixerState;
use crate::pcm::decode_be_sample;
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
}

#[derive(Clone, Default)]
struct TrackBlockCache {
    index: Option<u32>,
    bytes: Vec<u8>,
}

struct SongWampleSource {
    audio: SongAudio,
    fst: WordSwapSource<Box<dyn SectorSource>>,
    blocks: Vec<TrackBlockCache>,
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

    fn read_wample(&mut self, track: usize, wample: u32) -> Result<Vec<u8>, PlaybackError> {
        let track_index = u32::try_from(track).map_err(|_| PlaybackError::InvalidTrack(track))?;
        let wamples_per_block = self.audio.wamples_per_block();
        if wamples_per_block == 0 {
            return Err(PlaybackError::InvalidWample);
        }
        let block_index = wample / wamples_per_block;
        let within = wample % wamples_per_block;
        let needs_reload = self
            .blocks
            .get(track)
            .is_none_or(|cache| cache.index != Some(block_index));
        if needs_reload {
            let bytes =
                self.audio
                    .read_track_block(self.fst.inner_mut(), block_index, track_index)?;
            let cache = self
                .blocks
                .get_mut(track)
                .ok_or(PlaybackError::InvalidTrack(track))?;
            cache.index = Some(block_index);
            cache.bytes = bytes;
        }
        let bytes_per_sample = self.audio.bytes_per_sample();
        let sample_bytes = usize::try_from(self.audio.chanmult())
            .ok()
            .and_then(|value| value.checked_mul(bytes_per_sample))
            .ok_or(PlaybackError::InvalidWample)?;
        let start = usize::try_from(within)
            .ok()
            .and_then(|value| value.checked_mul(sample_bytes))
            .ok_or(PlaybackError::InvalidWample)?;
        let cache = self
            .blocks
            .get(track)
            .ok_or(PlaybackError::InvalidTrack(track))?;
        let bytes = cache
            .bytes
            .get(start..start.saturating_add(bytes_per_sample))
            .ok_or(PlaybackError::InvalidWample)?;
        Ok(bytes.to_vec())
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
}

pub struct PlaybackRenderer {
    source: Box<dyn WampleSource>,
    recorder: RecorderState,
    mixer: MixerState,
    meter_peaks: Vec<f32>,
    master_peaks: [f32; 2],
}

impl PlaybackRenderer {
    pub fn new(source: Box<dyn WampleSource>, recorder: RecorderState, mixer: MixerState) -> Self {
        let meter_peaks = vec![0.0; source.tracks()];
        Self {
            source,
            recorder,
            mixer,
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
        let blocks = vec![TrackBlockCache::default(); tracks];
        Ok(Self::new(
            Box::new(SongWampleSource { audio, fst, blocks }),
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
        self.mixer = mixer;
    }

    fn read_frame(&mut self, position: u32) -> Option<Vec<f32>> {
        let bits = self.source.bits();
        let tracks = self.source.tracks();
        let bytes_per_sample = usize::from(bits.saturating_add(7) / 8);
        let scale = 2f32.powi(i32::from(bits) - 1);
        let mut samples = Vec::with_capacity(tracks);
        for track in 0..tracks {
            let bytes = self.source.read_wample(track, position).ok()?;
            let bytes = bytes.get(..bytes_per_sample)?;
            let sample = decode_be_sample(bytes, bits)?;
            let amplitude = (sample as f32 / scale).abs();
            if let Some(peak) = self.meter_peaks.get_mut(track) {
                *peak = (*peak).max(amplitude);
            }
            samples.push(sample as f32 / scale);
        }
        (samples.len() == tracks).then_some(samples)
    }
}

impl AudioSource for PlaybackRenderer {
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

            let Some(samples) = self.read_frame(position) else {
                break;
            };
            let (left, right) = self.mixer.mix_frame(&samples);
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
            let Some(dry) = self.read_frame(position) else {
                break;
            };
            let mut monitored = dry.clone();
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
            for (index, sample) in dry.iter().enumerate() {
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
