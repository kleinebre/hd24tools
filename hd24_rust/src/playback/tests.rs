use super::*;
use crate::pcm::encode_be_sample;
use crate::recorder::{RecorderState, TransportState};
use crate::{EqBand, MixerState};
use std::path::PathBuf;

struct FakeWampleSource {
    samples: Vec<i32>,
    tracks: usize,
    bits: u16,
    rate: u32,
}

impl FakeWampleSource {
    fn new(samples: Vec<i32>, tracks: usize) -> Self {
        Self {
            samples,
            tracks,
            bits: 24,
            rate: 48_000,
        }
    }
}

impl WampleSource for FakeWampleSource {
    fn tracks(&self) -> usize {
        self.tracks
    }

    fn bits(&self) -> u16 {
        self.bits
    }

    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn wamples(&self) -> u32 {
        self.samples.len() as u32
    }

    fn read_wample(&mut self, track: usize, wample: u32) -> Result<Vec<u8>, PlaybackError> {
        let index = (wample as usize).saturating_mul(self.tracks) + track;
        let sample = self.samples.get(index).copied().unwrap_or(0);
        let mut bytes = vec![0; 3];
        if !encode_be_sample(sample, self.bits, &mut bytes) {
            return Err(PlaybackError::InvalidWample);
        }
        Ok(bytes)
    }
}

fn renderer(samples: Vec<i32>, tracks: usize) -> PlaybackRenderer {
    let total = samples.len() as u32 / tracks as u32;
    let mut recorder = RecorderState::new(tracks, 48_000);
    recorder.set_song_length(total);
    recorder.play();
    PlaybackRenderer::new(
        Box::new(FakeWampleSource::new(samples, tracks)),
        recorder,
        MixerState::new(24, 48_000),
    )
}

fn sine_wamples(frequency: f32, frames: usize, amplitude: f32) -> Vec<i32> {
    let scale = 2f32.powi(23) - 1.0;
    (0..frames)
        .map(|index| {
            let phase = index as f32 / 48_000.0 * 2.0 * std::f32::consts::PI * frequency;
            (phase.sin() * amplitude * scale) as i32
        })
        .collect()
}

#[test]
fn renders_mixer_processed_stereo_frames() {
    let mut renderer = renderer(vec![4_194_304, -2_097_152], 2);
    let mut output = vec![0.0; 2];

    let rendered = renderer.render(1, &mut output);

    assert_eq!(rendered, 1);
    assert!((output[0] - 0.125).abs() < 0.0001);
    assert!((output[1] - 0.125).abs() < 0.0001);
    assert_eq!(renderer.recorder().position_wample, 1);
}

#[test]
fn tracks_peak_levels_for_vu_meters() {
    let mut renderer = renderer(vec![4_194_304, -8_388_608], 2);
    let mut output = vec![0.0; 2];

    renderer.render(1, &mut output);

    let peaks = renderer.meter_peaks();
    assert_eq!(peaks.len(), 2);
    assert!((peaks[0] - 0.5).abs() < 0.0001);
    assert!((peaks[1] - 1.0).abs() < 0.0001);
}

#[test]
fn clears_meter_peaks_when_stopped() {
    let mut renderer = renderer(vec![8_388_608], 1);
    let mut output = vec![0.0; 4];

    renderer.render(4, &mut output);

    assert_eq!(renderer.recorder().transport, TransportState::Stopped);
    assert!(renderer.meter_peaks().iter().all(|peak| *peak == 0.0));
}

#[test]
fn respects_fader_pan_mute_and_solo() {
    let mut renderer = renderer(vec![4_194_304, 4_194_304], 2);
    let mut mixer = MixerState::new(24, 48_000);
    mixer.bypass = false;
    mixer.channel_mut(0).unwrap().bypass = false;
    mixer.channel_mut(0).unwrap().pan = -1.0;
    mixer.channel_mut(1).unwrap().bypass = false;
    mixer.channel_mut(1).unwrap().mute = true;
    renderer.set_mixer(mixer);
    let mut output = vec![0.0; 2];

    renderer.render(1, &mut output);

    assert!((output[0] - 0.5).abs() < 0.0001);
    assert!(output[1].abs() < 0.0001);
}

#[test]
fn fader_scales_audio_when_soloing_a_channel_during_playback() {
    fn render(fader: f32) -> [f32; 2] {
        let mut renderer = renderer(vec![-8_388_608, 4_194_304], 2);
        let mut mixer = MixerState::new(24, 48_000);
        mixer.set_bypass(false).unwrap();
        mixer.set_channel_bypass(0, false).unwrap();
        mixer.set_channel_bypass(1, false).unwrap();
        mixer.set_solo(1, true).unwrap();
        mixer.set_fader(1, fader).unwrap();
        renderer.set_mixer(mixer);
        let mut output = vec![0.0; 2];

        renderer.render(1, &mut output);

        [output[0], output[1]]
    }

    let unity = render(90.0);
    let reduced = render(30.0);

    assert!((unity[0] - 0.25).abs() < 0.0001);
    assert!((unity[1] - 0.25).abs() < 0.0001);
    assert!((reduced[0] - 0.025).abs() < 0.0001);
    assert!((reduced[1] - 0.025).abs() < 0.0001);
}

#[test]
fn set_mixer_applies_pan_after_global_bypass_cleared() {
    let mut renderer = renderer(vec![4_194_304], 1);
    let mut mixer = MixerState::new(24, 48_000);
    mixer.set_bypass(false).unwrap();
    mixer.set_pan(0, -1.0).unwrap();
    renderer.set_mixer(mixer);
    let mut output = vec![0.0; 2];

    renderer.render(1, &mut output);

    assert!((output[0] - 0.5).abs() < 0.0001);
    assert!(output[1].abs() < 0.0001);
}

#[test]
fn set_mixer_applies_eq_after_global_bypass_cleared() {
    let frames = 4_800;
    let peak = |gain_db: f32| {
        let mut renderer = renderer(sine_wamples(100.0, frames, 0.1), 1);
        let mut mixer = MixerState::new(24, 48_000);
        mixer.set_bypass(false).unwrap();
        mixer
            .set_eq(
                0,
                0,
                EqBand {
                    enabled: true,
                    frequency: 100.0,
                    gain_db,
                    q: 1.0,
                },
            )
            .unwrap();
        renderer.set_mixer(mixer);
        let mut output = vec![0.0; frames * 2];

        renderer.render(frames, &mut output);

        output
            .iter()
            .map(|value| value.abs())
            .fold(0.0f32, f32::max)
    };

    let plain = peak(0.0);
    let boosted = peak(12.0);

    assert!(
        boosted > plain * 1.5,
        "EQ boost should raise peak: {boosted} vs {plain}"
    );
}

#[test]
fn stops_at_end_of_song() {
    let mut renderer = renderer(vec![4_194_304], 1);
    let mut output = vec![0.0; 4];

    let rendered = renderer.render(4, &mut output);

    assert_eq!(rendered, 1);
    assert_eq!(renderer.recorder().transport, TransportState::Stopped);
    assert_eq!(output[2], 0.0);
    assert_eq!(output[3], 0.0);
}

#[test]
fn loops_within_selected_bounds() {
    let mut renderer = renderer(vec![4_194_304, -4_194_304, 0], 1);
    let mut recorder = renderer.recorder();
    recorder.loop_enabled = true;
    recorder.loop_start = 0;
    recorder.loop_end = 2;
    renderer.set_recorder_state(recorder);
    let mut output = vec![0.0; 6];

    let rendered = renderer.render(3, &mut output);

    assert_eq!(rendered, 3);
    assert_eq!(renderer.recorder().position_wample, 1);
    assert!((output[0] - 0.25).abs() < 0.0001);
    assert!((output[4] - 0.25).abs() < 0.0001);
}

#[test]
fn opens_a_song_from_a_smart_image() {
    let image = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../images/longliverec.h24");

    let renderer = PlaybackRenderer::open(&image, 1, 1).unwrap();

    assert_eq!(renderer.output_rate(), 44_100);
    assert_eq!(renderer.track_count(), 2);
    assert!(renderer.recorder().song_wamples > 16);
}

#[test]
fn renders_a_full_real_image_buffer() {
    let image = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../images/weekend.h24");
    let mut renderer = PlaybackRenderer::open(&image, 1, 1).unwrap();
    let mut state = renderer.recorder();
    state.play();
    renderer.set_recorder_state(state);
    let mut output = vec![0.0; 1024];

    let rendered = renderer.render(512, &mut output);

    assert_eq!(rendered, 512);
    assert_eq!(renderer.recorder().position_wample, 512);
}

#[test]
fn rejects_invalid_song_selections() {
    let image = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../images/longliverec.h24");

    assert!(PlaybackRenderer::open(&image, 0, 1).is_err());
    assert!(PlaybackRenderer::open(&image, 99, 1).is_err());
    assert!(PlaybackRenderer::open(&image, 1, 0).is_err());
    assert!(PlaybackRenderer::open(&image, 1, 99).is_err());
}

#[cfg(jack)]
mod jack_render {
    use super::*;
    use crate::{JACK_OUTPUT_COUNT, JACK_TRACK_PORTS, JackRenderRequest};

    fn request<'a>(
        frames: usize,
        transport_frame: u32,
        playing: bool,
        all_input: bool,
        inputs: &'a [Vec<f32>],
    ) -> JackRenderRequest<'a> {
        JackRenderRequest {
            frames,
            transport_frame,
            playing,
            all_input,
            inputs,
        }
    }

    fn outputs(frames: usize) -> Vec<Vec<f32>> {
        vec![vec![0.0; frames]; JACK_OUTPUT_COUNT]
    }

    #[test]
    fn renders_dry_tracks_and_master() {
        let sample = 4_194_304;
        let mut renderer = renderer(vec![sample], 1);
        let inputs = vec![vec![0.25; 1]; JACK_TRACK_PORTS];
        let mut rendered = outputs(1);
        let request = request(1, 0, true, false, &inputs);

        let frames = renderer.render_jack(&request, &mut rendered);

        assert_eq!(frames, 1);
        assert!((rendered[0][0] - 0.5).abs() < 0.0001);
        assert!((rendered[JACK_TRACK_PORTS][0] - 0.25).abs() < 0.0001);
        assert!((rendered[JACK_TRACK_PORTS + 1][0] - 0.25).abs() < 0.0001);
        assert_eq!(renderer.recorder().position_wample, 1);
    }

    #[test]
    fn monitors_inputs_when_all_input_is_enabled() {
        let mut renderer = renderer(vec![4_194_304], 1);
        let inputs = vec![vec![0.25; 1]; JACK_TRACK_PORTS];
        let mut rendered = outputs(1);
        let request = request(1, 0, true, true, &inputs);

        renderer.render_jack(&request, &mut rendered);

        assert!((rendered[0][0] - 0.25).abs() < 0.0001);
        assert!((rendered[JACK_TRACK_PORTS][0] - 0.125).abs() < 0.0001);
        assert!((rendered[JACK_TRACK_PORTS + 1][0] - 0.125).abs() < 0.0001);
    }

    #[test]
    fn renders_silence_when_transport_is_stopped() {
        let mut renderer = renderer(vec![4_194_304], 1);
        let inputs = vec![vec![0.25; 2]; JACK_TRACK_PORTS];
        let mut rendered = outputs(2);
        let request = request(2, 0, false, false, &inputs);

        let frames = renderer.render_jack(&request, &mut rendered);

        assert_eq!(frames, 0);
        assert!(
            rendered
                .iter()
                .all(|buffer| buffer.iter().all(|value| *value == 0.0))
        );
        assert_eq!(renderer.recorder().transport, TransportState::Stopped);
        assert_eq!(renderer.recorder().position_wample, 0);
    }

    #[test]
    fn follows_jack_transport_position() {
        let samples = vec![4_194_304; 4];
        let mut renderer = renderer(samples, 1);
        let inputs = vec![vec![0.0; 1]; JACK_TRACK_PORTS];
        let mut rendered = outputs(1);
        let request = request(1, 2, true, false, &inputs);

        renderer.render_jack(&request, &mut rendered);

        assert_eq!(renderer.recorder().position_wample, 3);
        assert!((rendered[0][0] - 0.5).abs() < 0.0001);
    }

    #[test]
    fn idle_renderer_outputs_silence() {
        let mut renderer = PlaybackRenderer::idle();
        let inputs = vec![vec![0.0; 4]; JACK_TRACK_PORTS];
        let mut rendered = vec![vec![1.0; 4]; JACK_OUTPUT_COUNT];
        let request = request(4, 0, true, false, &inputs);

        let frames = renderer.render_jack(&request, &mut rendered);

        assert_eq!(frames, 4);
        assert!(
            rendered
                .iter()
                .all(|buffer| buffer.iter().all(|value| *value == 0.0))
        );
    }
}
