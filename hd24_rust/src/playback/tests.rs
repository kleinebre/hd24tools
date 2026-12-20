use super::*;
#[cfg(jack)]
use crate::audio_backend::JackRenderRequest;
use crate::mount_speed::required_capture_bytes_per_second;
use crate::pcm::encode_be_sample;
use crate::recorder::{InputRoutingPreset, RecorderState, ScrubDirection, TransportState};
use crate::sector::SECTOR_SIZE;
use crate::tests::support::{
    CountingSource, TempImage, allocation, create_test_image, song, superblock,
};
use crate::{EqBand, MixerState, OpenMode};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn smart_image(wamples: u32) -> TempImage {
    let image = TempImage::new("playback");
    create_test_image(image.path(), &[("Playback", 44_100, 2)], wamples);
    image
}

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

const TEST_TRACKS: u32 = 3;
const TEST_BLOCK_SECTORS: u32 = 3;
const TEST_WAMPLES_PER_BLOCK: u32 = 170;
const TEST_BYTES_PER_SAMPLE: usize = 3;
const TEST_TRACK_BYTES: usize = TEST_BLOCK_SECTORS as usize * SECTOR_SIZE / TEST_TRACKS as usize;

fn expected_sample(block: u32, track: u32, wample: u32) -> i32 {
    (block * 1000 + track * 100 + wample) as i32
}

fn block_indices(cache: &AudioBlockRing) -> (Option<u32>, Option<u32>, Option<u32>, Option<u32>) {
    (
        cache.buffers[cache.previous].index,
        cache.buffers[cache.current].index,
        cache.buffers[cache.next].index,
        cache.buffers[cache.spare].index,
    )
}

fn test_audio() -> (
    SongAudio,
    WordSwapSource<Box<dyn SectorSource>>,
    Arc<AtomicUsize>,
) {
    let mut data = vec![0u8; 13 * SECTOR_SIZE];
    for block in 0..4 {
        let block_start = ((1 + block * TEST_BLOCK_SECTORS) as usize) * SECTOR_SIZE;
        for track in 0..TEST_TRACKS {
            let track_start = block_start + track as usize * TEST_TRACK_BYTES;
            for wample in 0..TEST_WAMPLES_PER_BLOCK {
                let offset = track_start + wample as usize * TEST_BYTES_PER_SAMPLE;
                assert!(encode_be_sample(
                    expected_sample(block, track, wample),
                    24,
                    &mut data[offset..offset + TEST_BYTES_PER_SAMPLE]
                ));
            }
        }
    }
    let (counting, reads) = CountingSource::new(data);
    let entry = song(TEST_TRACKS as u8, 48_000, 24, TEST_WAMPLES_PER_BLOCK * 4);
    let audio =
        SongAudio::new(superblock(TEST_BLOCK_SECTORS), entry, allocation(&[(1, 4)])).unwrap();
    let fst = WordSwapSource::new(Box::new(counting) as Box<dyn SectorSource>);
    (audio, fst, reads)
}

fn sine_sample(wample: u32) -> i32 {
    let phase = f64::from(wample) * 2.0 * std::f64::consts::PI / 100.0;
    (phase.sin() * 8_000_000.0).round() as i32
}

fn sine_source(slip: i32) -> SongWampleSource {
    let mut data = vec![0u8; 13 * SECTOR_SIZE];
    for block in 0..4 {
        let block_start = ((1 + block * TEST_BLOCK_SECTORS) as usize) * SECTOR_SIZE;
        for track in 0..TEST_TRACKS {
            let track_start = block_start + track as usize * TEST_TRACK_BYTES;
            for wample in 0..TEST_WAMPLES_PER_BLOCK {
                let absolute = block * TEST_WAMPLES_PER_BLOCK + wample;
                let offset = track_start + wample as usize * TEST_BYTES_PER_SAMPLE;
                assert!(encode_be_sample(
                    sine_sample(absolute),
                    24,
                    &mut data[offset..offset + TEST_BYTES_PER_SAMPLE]
                ));
            }
        }
    }
    let (counting, _) = CountingSource::new(data);
    let mut entry = song(TEST_TRACKS as u8, 48_000, 24, TEST_WAMPLES_PER_BLOCK * 4);
    entry.track_slips[1] = slip;
    let audio =
        SongAudio::new(superblock(TEST_BLOCK_SECTORS), entry, allocation(&[(1, 4)])).unwrap();
    SongWampleSource::new(
        audio,
        WordSwapSource::new(Box::new(counting) as Box<dyn SectorSource>),
    )
}

#[test]
fn identical_sine_tracks_are_in_phase_without_track_slip() {
    let mut source = sine_source(0);

    for wample in 100..140 {
        assert_eq!(source.read_sample(0, wample).unwrap(), sine_sample(wample));
        assert_eq!(source.read_sample(1, wample).unwrap(), sine_sample(wample));
    }
}

#[test]
fn track_slip_can_be_changed_live() {
    let mut source = sine_source(0);

    for wample in 10..20 {
        assert_eq!(source.read_sample(1, wample).unwrap(), sine_sample(wample));
    }

    source.set_track_slip(1, 50);

    for wample in 10..20 {
        assert_eq!(
            source.read_sample(1, wample).unwrap(),
            sine_sample(wample + 50)
        );
    }
}

#[test]
fn track_slip_moves_a_sine_track_half_a_period_out_of_phase() {
    let mut source = sine_source(50);

    for wample in 10..TEST_WAMPLES_PER_BLOCK + 10 {
        let first = source.read_sample(0, wample).unwrap();
        let slipped = source.read_sample(1, wample).unwrap();
        assert!(
            (slipped + first).abs() <= 1,
            "wample {wample}: first={first}, slipped={slipped}"
        );
    }
}

#[test]
fn signed_track_slip_reads_earlier_or_later_samples() {
    let (audio, fst, _) = test_audio();
    let mut slipped = audio.song().clone();
    slipped.track_slips[1] = -3;
    let mut source = SongWampleSource::new(
        SongAudio::new(
            superblock(TEST_BLOCK_SECTORS),
            slipped,
            allocation(&[(1, 4)]),
        )
        .unwrap(),
        fst,
    );

    assert_eq!(source.read_sample(1, 5).unwrap(), expected_sample(0, 1, 2));
    assert_eq!(source.read_sample(1, 3).unwrap(), expected_sample(0, 1, 0));
    assert_eq!(source.read_sample(1, 2).unwrap(), 0);
}

#[test]
fn negative_track_slip_across_a_block_boundary_reuses_cached_blocks() {
    let (audio, fst, reads) = test_audio();
    let mut slipped = audio.song().clone();
    slipped.track_slips[1] = -3;
    let mut source = SongWampleSource::new(
        SongAudio::new(
            superblock(TEST_BLOCK_SECTORS),
            slipped,
            allocation(&[(1, 4)]),
        )
        .unwrap(),
        fst,
    );

    source.read_sample(0, TEST_WAMPLES_PER_BLOCK).unwrap();
    let reads_after_warmup = reads.load(Ordering::SeqCst);

    for wample in TEST_WAMPLES_PER_BLOCK..TEST_WAMPLES_PER_BLOCK + 20 {
        source.read_sample(0, wample).unwrap();
        source.read_sample(1, wample).unwrap();
    }

    assert_eq!(reads.load(Ordering::SeqCst), reads_after_warmup);
}

#[test]
fn positive_track_slip_can_cross_an_audio_block_boundary() {
    let (audio, fst, _) = test_audio();
    let mut slipped = audio.song().clone();
    slipped.track_slips[1] = 5;
    let mut source = SongWampleSource::new(
        SongAudio::new(
            superblock(TEST_BLOCK_SECTORS),
            slipped,
            allocation(&[(1, 4)]),
        )
        .unwrap(),
        fst,
    );

    assert_eq!(
        source.read_sample(1, TEST_WAMPLES_PER_BLOCK - 3).unwrap(),
        expected_sample(1, 1, 2)
    );
}

#[test]
fn positive_track_slip_across_a_block_boundary_reuses_cached_blocks() {
    let (audio, fst, reads) = test_audio();
    let mut slipped = audio.song().clone();
    slipped.track_slips[1] = TEST_WAMPLES_PER_BLOCK as i32 - 1;
    let mut source = SongWampleSource::new(
        SongAudio::new(
            superblock(TEST_BLOCK_SECTORS),
            slipped,
            allocation(&[(1, 4)]),
        )
        .unwrap(),
        fst,
    );

    source.read_sample(0, 1).unwrap();
    let reads_after_warmup = reads.load(Ordering::SeqCst);

    for wample in 1..20 {
        source.read_sample(0, wample).unwrap();
        source.read_sample(1, wample).unwrap();
    }

    assert_eq!(reads.load(Ordering::SeqCst), reads_after_warmup);
}

#[test]
fn reads_one_full_block_for_all_tracks() {
    let (audio, fst, reads) = test_audio();
    let mut source = SongWampleSource::new(audio, fst);

    for wample in 0..TEST_WAMPLES_PER_BLOCK {
        for track in 0..TEST_TRACKS {
            let sample = source.read_sample(track as usize, wample).unwrap();
            assert_eq!(sample, expected_sample(0, track, wample));
        }
    }

    assert_eq!(reads.load(Ordering::SeqCst), 2);
}

#[test]
fn keeps_previous_current_and_next_around_a_moving_head() {
    let (audio, mut fst, reads) = test_audio();
    let mut cache = AudioBlockRing::new();

    cache.ensure_current(&audio, fst.inner_mut(), 1).unwrap();
    assert_eq!(block_indices(&cache), (Some(0), Some(1), Some(2), None));
    assert_eq!(reads.load(Ordering::SeqCst), 3);

    cache.ensure_current(&audio, fst.inner_mut(), 2).unwrap();
    assert_eq!(block_indices(&cache), (Some(1), Some(2), Some(3), None));
    assert_eq!(reads.load(Ordering::SeqCst), 4);

    cache.ensure_current(&audio, fst.inner_mut(), 1).unwrap();
    assert_eq!(block_indices(&cache), (Some(0), Some(1), Some(2), None));
    assert_eq!(reads.load(Ordering::SeqCst), 5);
}

#[test]
fn reanchors_when_reading_outside_the_cached_window() {
    let (audio, mut fst, reads) = test_audio();
    let mut cache = AudioBlockRing::new();

    cache.ensure_current(&audio, fst.inner_mut(), 1).unwrap();
    cache.ensure_current(&audio, fst.inner_mut(), 3).unwrap();

    assert_eq!(block_indices(&cache), (Some(2), Some(3), None, None));
    assert_eq!(reads.load(Ordering::SeqCst), 5);
}

#[test]
fn recycles_the_oldest_ring_buffer_when_advancing() {
    let (audio, mut fst, reads) = test_audio();
    let mut cache = AudioBlockRing::new();

    cache.ensure_current(&audio, fst.inner_mut(), 1).unwrap();
    let old_previous = cache.previous;
    let old_current = cache.current;
    let old_next = cache.next;
    let old_spare = cache.spare;

    cache.ensure_current(&audio, fst.inner_mut(), 2).unwrap();

    assert_eq!(cache.previous, old_current);
    assert_eq!(cache.current, old_next);
    assert_eq!(cache.next, old_spare);
    assert_eq!(cache.spare, old_previous);
    assert_eq!(block_indices(&cache), (Some(1), Some(2), Some(3), None));
    assert_eq!(reads.load(Ordering::SeqCst), 4);
}

#[test]
fn recycles_the_oldest_ring_buffer_when_rewinding() {
    let (audio, mut fst, reads) = test_audio();
    let mut cache = AudioBlockRing::new();

    cache.ensure_current(&audio, fst.inner_mut(), 2).unwrap();
    let old_previous = cache.previous;
    let old_current = cache.current;
    let old_next = cache.next;
    let old_spare = cache.spare;

    cache.ensure_current(&audio, fst.inner_mut(), 1).unwrap();

    assert_eq!(cache.previous, old_spare);
    assert_eq!(cache.current, old_previous);
    assert_eq!(cache.next, old_current);
    assert_eq!(cache.spare, old_next);
    assert_eq!(block_indices(&cache), (Some(0), Some(1), Some(2), None));
    assert_eq!(reads.load(Ordering::SeqCst), 4);
}

#[test]
fn resets_a_ring_buffer_modified_flag_when_loaded_from_disk() {
    let (audio, mut fst, reads) = test_audio();
    let mut cache = AudioBlockRing::new();

    cache.ensure_current(&audio, fst.inner_mut(), 1).unwrap();
    assert!(cache.buffers.iter().all(|buffer| !buffer.modified));

    let spare = cache.spare;
    cache.buffers[spare].modified = true;
    cache.buffers[cache.current].modified = true;

    cache.read_into_spare(&audio, fst.inner_mut(), 2).unwrap();

    assert!(!cache.buffers[spare].modified);
    assert!(cache.buffers[cache.current].modified);
    assert_eq!(reads.load(Ordering::SeqCst), 4);
}

#[test]
fn reads_past_the_end_of_the_image_as_silence() {
    let (audio, fst, reads) = test_audio();
    let mut source = SongWampleSource::new(audio, fst);

    source.read_sample(0, 0).unwrap();
    let reads_after_load = reads.load(Ordering::SeqCst);

    for wample in 4 * TEST_WAMPLES_PER_BLOCK..5 * TEST_WAMPLES_PER_BLOCK {
        for track in 0..TEST_TRACKS {
            assert_eq!(source.read_sample(track as usize, wample).unwrap(), 0);
        }
    }

    assert_eq!(reads.load(Ordering::SeqCst), reads_after_load);
}

#[test]
fn edge_block_reads_keep_the_available_neighbours() {
    let (audio, fst, reads) = test_audio();
    let mut source = SongWampleSource::new(audio, fst);

    source.read_sample(0, 0).unwrap();
    let first_window = block_indices(&source.blocks);
    source.read_sample(0, TEST_WAMPLES_PER_BLOCK / 4).unwrap();
    assert_eq!(block_indices(&source.blocks), first_window);
    assert_eq!(reads.load(Ordering::SeqCst), 2);

    let last_head = 3 * TEST_WAMPLES_PER_BLOCK + TEST_WAMPLES_PER_BLOCK / 2;
    source.read_sample(0, last_head).unwrap();
    let last_window = block_indices(&source.blocks);
    source.read_sample(0, last_head + 1).unwrap();
    assert_eq!(block_indices(&source.blocks), last_window);
    assert_eq!(reads.load(Ordering::SeqCst), 4);
}

#[test]
fn drops_stale_neighbours_after_a_non_adjacent_seek() {
    let (audio, mut fst, reads) = test_audio();
    let mut cache = AudioBlockRing::new();

    cache.ensure_current(&audio, fst.inner_mut(), 0).unwrap();
    cache.ensure_current(&audio, fst.inner_mut(), 3).unwrap();

    assert_eq!(block_indices(&cache), (Some(2), Some(3), None, None));
    assert_eq!(reads.load(Ordering::SeqCst), 4);
}

#[test]
fn keeps_the_next_block_when_reading_backwards() {
    let (audio, fst, reads) = test_audio();
    let mut source = SongWampleSource::new(audio, fst);

    source.read_sample(0, TEST_WAMPLES_PER_BLOCK).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 3);

    source.read_sample(0, TEST_WAMPLES_PER_BLOCK - 1).unwrap();

    assert_eq!(reads.load(Ordering::SeqCst), 3);
    assert!(source.blocks.bytes_for(0).is_some());
    assert!(source.blocks.bytes_for(1).is_some());
}

#[test]
fn keeps_head_plus_minus_one_block_cached_as_the_head_moves() {
    let (audio, fst, reads) = test_audio();
    let mut source = SongWampleSource::new(audio, fst);

    source
        .read_sample(0, TEST_WAMPLES_PER_BLOCK + TEST_WAMPLES_PER_BLOCK / 2)
        .unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 3);
    assert!(source.blocks.bytes_for(0).is_some());
    assert!(source.blocks.bytes_for(2).is_some());

    let next_head = 2 * TEST_WAMPLES_PER_BLOCK;
    source.read_sample(0, next_head).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 4);
    assert!(source.blocks.bytes_for(1).is_some());
    assert!(source.blocks.bytes_for(3).is_some());

    for track in 0..TEST_TRACKS {
        let sample = source.read_sample(track as usize, next_head).unwrap();
        assert_eq!(sample, expected_sample(2, track, 0));
    }
    assert_eq!(reads.load(Ordering::SeqCst), 4);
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
fn playing_meter_uses_input_only_for_monitored_track() {
    let mut renderer = renderer(vec![4_194_304, 4_194_304], 2);
    let mut state = renderer.recorder();
    state.set_arm(0, true).unwrap();
    renderer.set_recorder_state(state);

    render_capture(&mut renderer, 1, 0.1, 0.2);

    let peaks = renderer.meter_peaks();
    assert!((peaks[0] - 0.1).abs() < 0.0001);
    assert!((peaks[1] - 0.5).abs() < 0.0001);
}

#[test]
fn all_input_during_playback_meters_input_only() {
    let mut renderer = renderer(vec![4_194_304, 4_194_304], 2);
    let mut state = renderer.recorder();
    state.set_all_input(true);
    renderer.set_recorder_state(state);

    render_capture(&mut renderer, 1, 0.1, 0.2);

    let peaks = renderer.meter_peaks();
    assert!((peaks[0] - 0.1).abs() < 0.0001);
    assert!((peaks[1] - 0.2).abs() < 0.0001);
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
fn set_mixer_preserves_meter_peaks() {
    let mut renderer = renderer(vec![4_194_304], 1);
    let mut mixer = MixerState::new(24, 48_000);
    mixer.bypass = false;
    mixer.channel_mut(0).unwrap().bypass = false;
    renderer.set_mixer(mixer);
    let mut output = vec![0.0; 2];
    renderer.render(1, &mut output);
    let peak = renderer.mixer_channel_peaks()[0];
    let master_left = renderer.mixer.master_peak_left();
    let master_right = renderer.mixer.master_peak_right();
    assert!(peak > 0.0);
    assert!(master_left > 0.0);
    assert!(master_right > 0.0);

    let mut updated = MixerState::new(24, 48_000);
    updated.set_fader(0, 42.0).unwrap();
    renderer.set_mixer(updated);

    let peaks = renderer.mixer_channel_peaks();
    assert_eq!(peaks[0], peak);
    assert!(peaks[1..].iter().all(|peak| *peak == 0.0));
    assert_eq!(renderer.mixer.master_peak_left(), master_left);
    assert_eq!(renderer.mixer.master_peak_right(), master_right);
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
    let image = smart_image(64);

    let renderer = PlaybackRenderer::open(image.path(), 1, 1).unwrap();

    assert_eq!(renderer.output_rate(), 44_100);
    assert_eq!(renderer.track_count(), 2);
    assert!(renderer.recorder().song_wamples > 16);
}

#[test]
fn renders_a_full_real_image_buffer() {
    let image = smart_image(2048);
    let mut renderer = PlaybackRenderer::open(image.path(), 1, 1).unwrap();
    let mut state = renderer.recorder();
    state.play();
    renderer.set_recorder_state(state);
    let mut output = vec![0.0; 1024];

    let rendered = renderer.render(512, &mut output);

    assert_eq!(rendered, 512);
    assert_eq!(renderer.recorder().position_wample, 512);
}

#[test]
fn playback_from_forked_undo_stack_hears_overlay_edits() {
    let image = smart_image(2048);
    let mut stack = crate::open_undo_stack(image.path(), OpenMode::ReadWrite).unwrap();
    stack
        .push_new_undo_layer(image.path(), "Replace audio")
        .unwrap();
    let (audio, _source) = SongAudio::open(image.path(), 1, 1).unwrap();
    let samples = vec![4_194_304; 256];
    audio
        .write_track_wamples(&mut stack, 0, 0, &samples)
        .unwrap();
    stack.sync().unwrap();

    let fork = crate::fork_undo_stack(image.path(), OpenMode::ReadOnly, &mut stack).unwrap();
    let mut renderer = PlaybackRenderer::open_with_source(fork, 1, 1).unwrap();
    let mut state = renderer.recorder();
    state.play();
    renderer.set_recorder_state(state);
    let mut output = vec![0.0; 128];

    renderer.render(128, &mut output);

    assert!(output.iter().any(|sample| sample.abs() > 0.1));
}

#[test]
fn rejects_invalid_song_selections() {
    let image = smart_image(64);

    assert!(PlaybackRenderer::open(image.path(), 0, 1).is_err());
    assert!(PlaybackRenderer::open(image.path(), 99, 1).is_err());
    assert!(PlaybackRenderer::open(image.path(), 1, 0).is_err());
    assert!(PlaybackRenderer::open(image.path(), 1, 99).is_err());
}

#[test]
fn stopped_renderer_meters_armed_input_without_advancing() {
    let (mut renderer, sink) = capture_renderer(4, 8, |recorder| {
        recorder.set_arm(0, true).unwrap();
        recorder.set_arm(1, true).unwrap();
        recorder.stop();
    });
    let input = CaptureFrames::stereo(vec![0.25, 0.5], vec![-0.25, -0.5]);

    renderer.monitor_input_peaks(2, &input);

    let peaks = renderer.meter_peaks();
    assert!((peaks[0] - 0.5).abs() < 0.0001);
    assert!((peaks[1] - 0.5).abs() < 0.0001);
    assert_eq!(peaks[2], 0.0);
    assert_eq!(renderer.recorder().position_wample, 0);
    assert_eq!(renderer.recorder().transport, TransportState::Stopped);
    assert!(sink.writes().is_empty());
}

#[test]
fn stopped_render_with_input_meters_input_and_outputs_silence() {
    let (mut renderer, _sink) = capture_renderer(4, 8, |recorder| {
        recorder.set_arm(0, true).unwrap();
        recorder.stop();
    });
    let input = [0.5, 0.0, 0.5, 0.0];
    let mut output = vec![1.0; 4];

    let rendered = renderer.render_with_input(2, &input, &mut output);

    assert_eq!(rendered, 0);
    assert!(output.iter().all(|value| *value == 0.0));
    assert!((renderer.meter_peaks()[0] - 0.5).abs() < 0.0001);
}

#[test]
fn all_input_meters_tracks_while_stopped_without_arming() {
    let (mut renderer, _sink) = capture_renderer(4, 8, |recorder| {
        recorder.set_all_input(true);
        recorder.stop();
    });
    let input = CaptureFrames::stereo(vec![0.25, 0.5], vec![-0.25, -0.5]);

    renderer.monitor_input_peaks(2, &input);

    let peaks = renderer.meter_peaks();
    assert!((peaks[0] - 0.5).abs() < 0.0001);
    assert!((peaks[1] - 0.5).abs() < 0.0001);
    assert!((peaks[2] - 0.5).abs() < 0.0001);
    assert!((peaks[3] - 0.5).abs() < 0.0001);
}

#[test]
fn stopped_meter_uses_maximum_across_callback() {
    let (mut renderer, _sink) = capture_renderer(4, 8, |recorder| {
        recorder.set_arm(0, true).unwrap();
        recorder.stop();
    });
    let input = CaptureFrames::stereo(vec![0.5, 0.1], vec![0.0, 0.0]);

    renderer.monitor_input_peaks(2, &input);

    assert!((renderer.meter_peaks()[0] - 0.5).abs() < 0.0001);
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
        inputs: &'a [&'a [f32]],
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

    fn input_views(buffers: &[Vec<f32>]) -> Vec<&[f32]> {
        buffers.iter().map(Vec::as_slice).collect()
    }

    fn render(
        renderer: &mut PlaybackRenderer,
        request: &JackRenderRequest,
        outputs: &mut [Vec<f32>],
    ) -> usize {
        let mut views: Vec<&mut [f32]> = outputs.iter_mut().map(Vec::as_mut_slice).collect();
        renderer.render_jack(request, &mut views)
    }

    #[test]
    fn renders_dry_tracks_and_master() {
        let sample = 4_194_304;
        let mut renderer = renderer(vec![sample], 1);
        let input_data = vec![vec![0.25; 1]; JACK_TRACK_PORTS];
        let inputs = input_views(&input_data);
        let mut rendered = outputs(1);
        let request = request(1, 0, true, false, &inputs);

        let frames = render(&mut renderer, &request, &mut rendered);

        assert_eq!(frames, 1);
        assert!((rendered[0][0] - 0.5).abs() < 0.0001);
        assert!((rendered[JACK_TRACK_PORTS][0] - 0.25).abs() < 0.0001);
        assert!((rendered[JACK_TRACK_PORTS + 1][0] - 0.25).abs() < 0.0001);
        assert_eq!(renderer.recorder().position_wample, 1);
    }

    #[test]
    fn reports_all_input_from_recorder_state() {
        let mut renderer = renderer(vec![4_194_304], 1);
        assert!(!renderer.all_input());
        let mut state = renderer.recorder();
        state.set_all_input(true);
        renderer.set_recorder_state(state);

        assert!(renderer.all_input());
    }

    #[test]
    fn monitors_inputs_when_all_input_is_enabled() {
        let mut renderer = renderer(vec![4_194_304], 1);
        let input_data = vec![vec![0.25; 1]; JACK_TRACK_PORTS];
        let inputs = input_views(&input_data);
        let mut rendered = outputs(1);
        let request = request(1, 0, true, true, &inputs);

        render(&mut renderer, &request, &mut rendered);

        assert!((rendered[0][0] - 0.25).abs() < 0.0001);
        assert!((rendered[JACK_TRACK_PORTS][0] - 0.125).abs() < 0.0001);
        assert!((rendered[JACK_TRACK_PORTS + 1][0] - 0.125).abs() < 0.0001);
        assert!((renderer.meter_peaks()[0] - 0.25).abs() < 0.0001);
    }

    #[test]
    fn renders_silence_when_transport_is_stopped() {
        let mut renderer = renderer(vec![4_194_304], 1);
        let input_data = vec![vec![0.25; 2]; JACK_TRACK_PORTS];
        let inputs = input_views(&input_data);
        let mut rendered = outputs(2);
        let request = request(2, 0, false, false, &inputs);

        let frames = render(&mut renderer, &request, &mut rendered);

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
    fn stopped_jack_callback_meters_armed_input_and_stays_silent() {
        let mut renderer = renderer(vec![4_194_304], 1);
        let mut state = renderer.recorder();
        state.set_arm(0, true).unwrap();
        state
            .set_track_input(0, crate::recorder::TrackInputSource::JackPort(3))
            .unwrap();
        state.stop();
        renderer.set_recorder_state(state);
        let mut input_data = vec![vec![0.0; 2]; JACK_TRACK_PORTS];
        input_data[3] = vec![0.25, 0.5];
        let inputs = input_views(&input_data);
        let mut rendered = outputs(2);
        let request = request(2, 0, false, false, &inputs);

        let frames = render(&mut renderer, &request, &mut rendered);

        assert_eq!(frames, 0);
        assert!(
            rendered
                .iter()
                .all(|buffer| buffer.iter().all(|value| *value == 0.0))
        );
        assert_eq!(renderer.recorder().transport, TransportState::Stopped);
        assert_eq!(renderer.recorder().position_wample, 0);
        assert!((renderer.meter_peaks()[0] - 0.5).abs() < 0.0001);
    }

    #[test]
    fn follows_jack_transport_position() {
        let samples = vec![4_194_304; 4];
        let mut renderer = renderer(samples, 1);
        let input_data = vec![vec![0.0; 1]; JACK_TRACK_PORTS];
        let inputs = input_views(&input_data);
        let mut rendered = outputs(1);
        let request = request(1, 2, true, false, &inputs);

        render(&mut renderer, &request, &mut rendered);

        assert_eq!(renderer.recorder().position_wample, 3);
        assert!((rendered[0][0] - 0.5).abs() < 0.0001);
    }

    #[test]
    fn idle_renderer_outputs_silence() {
        let mut renderer = PlaybackRenderer::idle();
        let input_data = vec![vec![0.0; 4]; JACK_TRACK_PORTS];
        let inputs = input_views(&input_data);
        let mut rendered = vec![vec![1.0; 4]; JACK_OUTPUT_COUNT];
        let request = request(4, 0, true, false, &inputs);

        let frames = render(&mut renderer, &request, &mut rendered);

        assert_eq!(frames, 4);
        assert!(
            rendered
                .iter()
                .all(|buffer| buffer.iter().all(|value| *value == 0.0))
        );
    }
}

#[derive(Clone, Default)]
struct RecordingSink {
    events: Arc<Mutex<Vec<CaptureEvent>>>,
}

impl RecordingSink {
    fn events(&self) -> Vec<CaptureEvent> {
        self.events.lock().unwrap().clone()
    }

    fn writes(&self) -> Vec<CapturedWample> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                CaptureEvent::Write(write) => Some(write),
                CaptureEvent::Flush => None,
            })
            .collect()
    }

    fn flush_count(&self) -> usize {
        self.events()
            .into_iter()
            .filter(|event| *event == CaptureEvent::Flush)
            .count()
    }
}

impl CaptureSink for RecordingSink {
    fn write(&mut self, wample: u32, track: usize, sample: i32) {
        self.events
            .lock()
            .unwrap()
            .push(CaptureEvent::Write(CapturedWample {
                wample,
                track,
                sample,
            }));
    }

    fn flush(&mut self) {
        self.events.lock().unwrap().push(CaptureEvent::Flush);
    }
}

struct ErrorSink {
    error: Option<String>,
}

impl CaptureSink for ErrorSink {
    fn write(&mut self, _wample: u32, _track: usize, _sample: i32) {}

    fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }
}

#[derive(Clone, Default)]
struct LocateEditSink {
    edits: Arc<Mutex<Vec<(usize, u32)>>>,
}

impl CaptureSink for LocateEditSink {
    fn write(&mut self, _wample: u32, _track: usize, _sample: i32) {}

    fn stage_locate_edit(&mut self, index: usize, wamples: u32) {
        self.edits.lock().unwrap().push((index, wamples));
    }
}

#[derive(Clone, Default)]
struct FailingCaptureSink {
    events: Arc<Mutex<Vec<CaptureEvent>>>,
    error: Arc<Mutex<Option<String>>>,
    failing: Arc<AtomicBool>,
}

impl FailingCaptureSink {
    fn writes(&self) -> Vec<CapturedWample> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                CaptureEvent::Write(write) => Some(*write),
                CaptureEvent::Flush => None,
            })
            .collect()
    }
}

impl CaptureSink for FailingCaptureSink {
    fn write(&mut self, wample: u32, track: usize, sample: i32) {
        self.events
            .lock()
            .unwrap()
            .push(CaptureEvent::Write(CapturedWample {
                wample,
                track,
                sample,
            }));
    }

    fn flush(&mut self) {
        self.events.lock().unwrap().push(CaptureEvent::Flush);
        if self.failing.load(Ordering::SeqCst) {
            *self.error.lock().unwrap() = Some("injected capture failure".to_owned());
        }
    }

    fn take_error(&mut self) -> Option<String> {
        self.error.lock().unwrap().take()
    }
}

fn capture_renderer(
    tracks: usize,
    wamples: u32,
    configure: impl FnOnce(&mut RecorderState),
) -> (PlaybackRenderer, RecordingSink) {
    let mut recorder = RecorderState::new(tracks, 48_000);
    recorder.set_song_length(wamples);
    recorder.set_drive_bytes_per_second(required_capture_bytes_per_second(96_000, 24));
    configure(&mut recorder);
    let sink = RecordingSink::default();
    let renderer = PlaybackRenderer::new_with_capture_sink(
        Box::new(FakeWampleSource::new(
            vec![0; tracks * wamples as usize],
            tracks,
        )),
        recorder,
        MixerState::new(24, 48_000),
        Box::new(sink.clone()),
    );
    (renderer, sink)
}

fn armed_for_capture(recorder: &mut RecorderState) {
    recorder.set_writable(true);
    recorder.set_input_available(true);
    recorder.set_drive_bytes_per_second(required_capture_bytes_per_second(96_000, 24));
    recorder.set_arm(0, true).unwrap();
    recorder.set_arm(1, true).unwrap();
    recorder.set_record(true).unwrap();
    recorder.play();
}

fn render_capture(renderer: &mut PlaybackRenderer, frames: usize, left: f32, right: f32) {
    let input = CaptureFrames::stereo(vec![left; frames], vec![right; frames]);
    let mut output = vec![0.0; frames * 2];
    renderer.render_capture(frames, &mut output, &input);
}

#[test]
fn capture_routes_left_to_odd_and_right_to_even_for_armed_tracks() {
    let (mut renderer, sink) = capture_renderer(4, 8, |recorder| {
        armed_for_capture(recorder);
        recorder.set_arm(2, true).unwrap();
        recorder.set_arm(3, true).unwrap();
    });

    let input = CaptureFrames::stereo(vec![0.25, 0.5], vec![-0.25, -0.5]);
    let mut output = vec![0.0; 4];
    renderer.render_capture(2, &mut output, &input);

    assert_eq!(
        sink.writes(),
        vec![
            CapturedWample {
                wample: 0,
                track: 0,
                sample: 2_097_152,
            },
            CapturedWample {
                wample: 0,
                track: 1,
                sample: -2_097_152,
            },
            CapturedWample {
                wample: 0,
                track: 2,
                sample: 2_097_152,
            },
            CapturedWample {
                wample: 0,
                track: 3,
                sample: -2_097_152,
            },
            CapturedWample {
                wample: 1,
                track: 0,
                sample: 4_194_304,
            },
            CapturedWample {
                wample: 1,
                track: 1,
                sample: -4_194_304,
            },
            CapturedWample {
                wample: 1,
                track: 2,
                sample: 4_194_304,
            },
            CapturedWample {
                wample: 1,
                track: 3,
                sample: -4_194_304,
            },
        ]
    );
}

#[test]
fn capture_mix_to_mono_averages_both_sides_for_every_armed_track() {
    let (mut renderer, sink) = capture_renderer(4, 8, |recorder| {
        armed_for_capture(recorder);
        recorder.set_routing(InputRoutingPreset::MixToMono);
    });

    render_capture(&mut renderer, 1, 0.25, 0.5);

    assert_eq!(
        sink.writes(),
        vec![
            CapturedWample {
                wample: 0,
                track: 0,
                sample: 3_145_728,
            },
            CapturedWample {
                wample: 0,
                track: 1,
                sample: 3_145_728,
            },
        ]
    );
}

#[test]
fn capture_left_only_feeds_every_armed_track() {
    let (mut renderer, sink) = capture_renderer(4, 8, |recorder| {
        armed_for_capture(recorder);
        recorder.set_routing(InputRoutingPreset::LeftOnly);
    });

    render_capture(&mut renderer, 1, 0.25, -0.5);

    assert_eq!(
        sink.writes(),
        vec![
            CapturedWample {
                wample: 0,
                track: 0,
                sample: 2_097_152,
            },
            CapturedWample {
                wample: 0,
                track: 1,
                sample: 2_097_152,
            },
        ]
    );
}

#[test]
fn capture_right_only_feeds_every_armed_track() {
    let (mut renderer, sink) = capture_renderer(4, 8, |recorder| {
        armed_for_capture(recorder);
        recorder.set_routing(InputRoutingPreset::RightOnly);
    });

    render_capture(&mut renderer, 1, 0.25, -0.5);

    assert_eq!(
        sink.writes(),
        vec![
            CapturedWample {
                wample: 0,
                track: 0,
                sample: -4_194_304,
            },
            CapturedWample {
                wample: 0,
                track: 1,
                sample: -4_194_304,
            },
        ]
    );
}

#[test]
fn set_capture_sink_replaces_the_default_sink() {
    let (mut renderer, initial_sink) = capture_renderer(2, 4, armed_for_capture);
    let replacement_sink = RecordingSink::default();

    renderer.set_capture_sink(Box::new(replacement_sink.clone()));
    render_capture(&mut renderer, 1, 0.25, -0.5);

    assert!(initial_sink.writes().is_empty());
    assert_eq!(
        replacement_sink.writes(),
        vec![
            CapturedWample {
                wample: 0,
                track: 0,
                sample: 2_097_152,
            },
            CapturedWample {
                wample: 0,
                track: 1,
                sample: -4_194_304,
            },
        ]
    );
}

#[test]
fn take_capture_sink_error_forwards_and_clears_the_error() {
    let mut renderer = PlaybackRenderer::idle();
    renderer.set_capture_sink(Box::new(ErrorSink {
        error: Some("disk full".to_owned()),
    }));

    assert_eq!(
        renderer.take_capture_sink_error(),
        Some("disk full".to_owned())
    );
    assert_eq!(renderer.take_capture_sink_error(), None);
}

#[test]
fn stage_locate_edit_forwards_to_capture_sink() {
    let mut renderer = PlaybackRenderer::idle();
    let sink = LocateEditSink::default();
    renderer.set_capture_sink(Box::new(sink.clone()));

    renderer.stage_locate_edit(21, 1_234);
    renderer.stage_locate_edit(22, 4_567);

    assert_eq!(
        sink.edits.lock().unwrap().as_slice(),
        &[(21, 1_234), (22, 4_567)]
    );
}

#[test]
fn render_with_input_feeds_capture_sink() {
    let (mut renderer, sink) = capture_renderer(2, 4, armed_for_capture);
    let mut output = vec![0.0; 4];

    renderer.render_with_input(2, &[0.25, -0.5, 0.5, -1.0], &mut output);

    assert_eq!(
        sink.writes(),
        vec![
            CapturedWample {
                wample: 0,
                track: 0,
                sample: 2_097_152,
            },
            CapturedWample {
                wample: 0,
                track: 1,
                sample: -4_194_304,
            },
            CapturedWample {
                wample: 1,
                track: 0,
                sample: 4_194_304,
            },
            CapturedWample {
                wample: 1,
                track: 1,
                sample: -8_388_607,
            },
        ]
    );
}

#[cfg(jack)]
#[test]
fn render_jack_feeds_capture_sink_from_input_ports() {
    let (mut renderer, sink) = capture_renderer(2, 4, armed_for_capture);
    let left = [0.25_f32, 0.5];
    let right = [-0.25_f32, -0.5];
    let inputs = [left.as_slice(), right.as_slice()];
    let request = JackRenderRequest {
        frames: 2,
        transport_frame: 0,
        playing: true,
        all_input: false,
        inputs: &inputs,
    };
    let mut buffers = vec![vec![0.0_f32; 2]; JACK_TRACK_PORTS + 2];
    let mut outputs: Vec<&mut [f32]> = buffers
        .iter_mut()
        .map(|buffer| buffer.as_mut_slice())
        .collect();

    renderer.render_jack(&request, &mut outputs);

    assert_eq!(
        sink.writes(),
        vec![
            CapturedWample {
                wample: 0,
                track: 0,
                sample: 2_097_152,
            },
            CapturedWample {
                wample: 0,
                track: 1,
                sample: -2_097_152,
            },
            CapturedWample {
                wample: 1,
                track: 0,
                sample: 4_194_304,
            },
            CapturedWample {
                wample: 1,
                track: 1,
                sample: -4_194_304,
            },
        ]
    );
    assert_eq!(buffers[0], vec![0.25, 0.5]);
}

#[test]
fn reversed_routing_swaps_capture_sides() {
    let (mut renderer, sink) = capture_renderer(2, 4, |recorder| {
        recorder.set_routing(InputRoutingPreset::RightOddLeftEven);
        armed_for_capture(recorder);
    });

    render_capture(&mut renderer, 1, 0.25, -0.5);

    assert_eq!(
        sink.writes(),
        vec![
            CapturedWample {
                wample: 0,
                track: 0,
                sample: -4_194_304,
            },
            CapturedWample {
                wample: 0,
                track: 1,
                sample: 2_097_152,
            },
        ]
    );
}

#[test]
fn unarmed_tracks_are_not_written_during_capture() {
    let (mut renderer, sink) = capture_renderer(4, 4, |recorder| {
        recorder.set_writable(true);
        recorder.set_input_available(true);
        recorder.set_arm(1, true).unwrap();
        recorder.set_record(true).unwrap();
        recorder.play();
    });

    render_capture(&mut renderer, 1, 0.25, -0.25);

    assert_eq!(sink.writes().len(), 1);
    assert_eq!(sink.writes()[0].track, 1);
}

#[test]
fn capture_only_writes_inside_the_punch_window() {
    let (mut renderer, sink) = capture_renderer(2, 8, |recorder| {
        recorder.set_writable(true);
        recorder.set_input_available(true);
        recorder.set_arm(0, true).unwrap();
        recorder.set_punch_in(2);
        recorder.set_punch_out(5);
        recorder.set_auto_rec(true);
        recorder.set_record(true).unwrap();
        recorder.play();
    });

    render_capture(&mut renderer, 7, 0.25, 0.25);

    assert_eq!(
        sink.writes()
            .iter()
            .map(|write| write.wample)
            .collect::<Vec<_>>(),
        vec![2, 3, 4]
    );
}

#[test]
fn rehearsal_punch_records_but_does_not_write_audio() {
    let (mut renderer, sink) = capture_renderer(2, 8, |recorder| {
        armed_for_capture(recorder);
        recorder.set_rehearsal(true);
    });

    assert!(renderer.recorder().recording);
    render_capture(&mut renderer, 4, 0.25, 0.25);

    assert!(renderer.recorder().recording);
    assert!(sink.writes().is_empty());
}

#[test]
fn rehearsal_auto_rec_tracks_punch_window_without_writing_audio() {
    let (mut renderer, sink) = capture_renderer(2, 8, |recorder| {
        recorder.set_writable(true);
        recorder.set_input_available(true);
        recorder.set_drive_bytes_per_second(required_capture_bytes_per_second(96_000, 24));
        recorder.set_arm(0, true).unwrap();
        recorder.set_punch_in(2);
        recorder.set_punch_out(5);
        recorder.set_auto_rec(true);
        recorder.set_rehearsal(true);
        recorder.set_record(true).unwrap();
        recorder.play();
    });

    render_capture(&mut renderer, 1, 0.25, 0.25);
    assert!(!renderer.recorder().recording);

    render_capture(&mut renderer, 1, 0.25, 0.25);
    assert!(renderer.recorder().recording);

    render_capture(&mut renderer, 3, 0.25, 0.25);
    assert!(!renderer.recorder().recording);

    assert!(sink.writes().is_empty());
}

#[test]
fn full_capture_block_flushes_at_boundary_and_partial_block_flushes_at_stop() {
    let (mut renderer, sink) = capture_renderer(2, CAPTURE_BLOCK_WAMPLES as u32 + 4, |recorder| {
        armed_for_capture(recorder);
    });

    render_capture(&mut renderer, CAPTURE_BLOCK_WAMPLES, 0.25, 0.25);
    assert_eq!(sink.flush_count(), 1);

    render_capture(&mut renderer, 4, 0.25, 0.25);
    assert_eq!(
        sink.flush_count(),
        1,
        "recording past the song end should not stop the take"
    );

    let mut state = renderer.recorder();
    state.stop();
    renderer.set_recorder_state(state);
    assert_eq!(
        sink.flush_count(),
        2,
        "the partial block should flush when the take stops"
    );
}

#[test]
fn partial_capture_block_flushes_when_stop_is_requested_early() {
    let (mut renderer, sink) = capture_renderer(2, 64, |recorder| {
        armed_for_capture(recorder);
    });

    render_capture(&mut renderer, 4, 0.25, 0.25);
    assert_eq!(sink.flush_count(), 0);

    let mut state = renderer.recorder();
    state.stop();
    renderer.set_recorder_state(state);

    assert_eq!(sink.flush_count(), 1);
}

#[test]
fn mid_buffer_record_event_starts_capture_at_its_sample_offset() {
    let (mut renderer, sink) = capture_renderer(2, 4, |recorder| {
        recorder.set_writable(true);
        recorder.set_input_available(true);
        recorder.set_arm(0, true).unwrap();
        recorder.play();
    });

    renderer.queue_record_event(RecordEvent {
        enabled: true,
        wample: 0,
        sample_offset: 2,
    });
    render_capture(&mut renderer, 4, 0.25, 0.25);

    assert_eq!(
        sink.writes()
            .iter()
            .map(|write| write.wample)
            .collect::<Vec<_>>(),
        vec![2, 3]
    );
}

#[test]
fn recorded_input_lands_at_the_playhead_timecode() {
    let start = 1_000u32;
    let first = 64usize;
    let second = 32usize;
    let total = first + second;
    let (mut renderer, sink) = capture_renderer(2, start + total as u32 + 8, |recorder| {
        armed_for_capture(recorder);
        recorder.seek(start);
    });

    let left: Vec<f32> = (0..total)
        .map(|frame| (frame as f32 + 1.0) / 128.0)
        .collect();
    let right = vec![0.0; total];
    let mut output = vec![0.0; first * 2];
    renderer.render_capture(
        first,
        &mut output,
        &CaptureFrames::stereo(left[..first].to_vec(), right[..first].to_vec()),
    );
    let mut output = vec![0.0; second * 2];
    renderer.render_capture(
        second,
        &mut output,
        &CaptureFrames::stereo(left[first..].to_vec(), right[first..].to_vec()),
    );

    let track0: Vec<CapturedWample> = sink
        .writes()
        .into_iter()
        .filter(|write| write.track == 0)
        .collect();
    let landed: Vec<u32> = track0.iter().map(|write| write.wample).collect();
    let expected: Vec<u32> = (0..total).map(|frame| start + frame as u32).collect();
    assert_eq!(
        landed, expected,
        "track 0 input landed at {landed:?}; expected {expected:?}"
    );
    for (frame, write) in track0.iter().enumerate() {
        assert_eq!(
            write.sample,
            input_sample_to_i24(InputSample::F32(left[frame])),
            "sample value changed at frame {frame}"
        );
    }
}

#[test]
fn capture_latency_writes_late_input_back_to_its_timecode() {
    let start = 500u32;
    let latency = 37u32;
    let frames = latency as usize + 16;
    let (mut renderer, sink) = capture_renderer(2, start + frames as u32 + 8, |recorder| {
        recorder.set_writable(true);
        recorder.set_input_available(true);
        recorder.set_drive_bytes_per_second(required_capture_bytes_per_second(96_000, 24));
        recorder.set_arm(0, true).unwrap();
        recorder.play();
        recorder.seek(start);
        recorder.set_record(true).unwrap();
    });
    renderer.set_capture_latency_wamples(latency);
    assert_eq!(renderer.capture_latency_wamples(), latency);

    let left: Vec<f32> = (0..frames)
        .map(|frame| (frame as f32 + 1.0) / 128.0)
        .collect();
    let mut output = vec![0.0; frames * 2];
    renderer.render_capture(
        frames,
        &mut output,
        &CaptureFrames::stereo(left.clone(), vec![0.0; frames]),
    );

    let track0: Vec<CapturedWample> = sink
        .writes()
        .into_iter()
        .filter(|write| write.track == 0)
        .collect();
    let landed: Vec<u32> = track0.iter().map(|write| write.wample).collect();
    let expected: Vec<u32> = (latency as usize..frames)
        .map(|frame| start + (frame - latency as usize) as u32)
        .collect();
    assert_eq!(
        landed, expected,
        "compensated input landed at {landed:?}; expected {expected:?}"
    );
    for (index, write) in track0.iter().enumerate() {
        let frame = index + latency as usize;
        assert_eq!(
            write.sample,
            input_sample_to_i24(InputSample::F32(left[frame])),
            "sample value changed at frame {frame}"
        );
    }
}

#[test]
fn capture_latency_does_not_write_before_the_punch_in() {
    let start = 100u32;
    let latency = 37u32;
    let frames = latency as usize + 4;
    let (mut renderer, sink) = capture_renderer(2, start + frames as u32 + 8, |recorder| {
        recorder.set_writable(true);
        recorder.set_input_available(true);
        recorder.set_drive_bytes_per_second(required_capture_bytes_per_second(96_000, 24));
        recorder.set_arm(0, true).unwrap();
        recorder.play();
        recorder.seek(start);
        recorder.set_record(true).unwrap();
    });
    renderer.set_capture_latency_wamples(latency);

    let mut output = vec![0.0; frames * 2];
    renderer.render_capture(
        frames,
        &mut output,
        &CaptureFrames::stereo(vec![0.5; frames], vec![0.0; frames]),
    );

    let landed: Vec<u32> = sink
        .writes()
        .into_iter()
        .filter(|write| write.track == 0)
        .map(|write| write.wample)
        .collect();
    assert_eq!(landed, vec![start, start + 1, start + 2, start + 3]);
}

#[test]
fn capture_latency_keeps_the_punch_crossfade_at_the_stored_address() {
    let start = 2_000u32;
    let latency = 100u32;
    let frames = 2_200usize;
    let (mut renderer, sink) = capture_renderer(2, start + frames as u32 + 100, |recorder| {
        recorder.set_writable(true);
        recorder.set_input_available(true);
        recorder.set_drive_bytes_per_second(required_capture_bytes_per_second(96_000, 24));
        recorder.set_arm(0, true).unwrap();
        recorder.set_punch_in(start);
        recorder.set_punch_out(start + frames as u32 + 100);
        recorder.set_auto_rec(true);
        recorder.set_record(true).unwrap();
        recorder.play();
        recorder.seek(start);
    });
    renderer.set_capture_latency_wamples(latency);

    let mut output = vec![0.0; frames * 2];
    renderer.render_capture(
        frames,
        &mut output,
        &CaptureFrames::stereo(vec![0.5; frames], vec![0.0; frames]),
    );

    let writes: Vec<CapturedWample> = sink
        .writes()
        .into_iter()
        .filter(|write| write.track == 0)
        .collect();
    assert_eq!(writes.first().map(|write| write.wample), Some(start));
    assert!(writes[0].sample.abs() < 1_000, "fade did not start at zero");
    let faded_in = writes
        .iter()
        .find(|write| write.wample == start + 959)
        .expect("write at the end of the crossfade");
    assert_eq!(faded_in.sample, 4_194_304);
}

#[test]
fn crossfade_tables_are_precomputed_for_both_curves() {
    let linear = crossfade_gain_table(CrossfadeCurve::Linear, 48_000);
    let equal_power = crossfade_gain_table(CrossfadeCurve::EqualPower, 48_000);

    assert_eq!(linear.len(), 960);
    assert_eq!(equal_power.len(), 960);
    assert!((linear[0]).abs() < 0.0001);
    assert!((linear[480] - 0.5).abs() < 0.001);
    assert!((linear[959] - 1.0).abs() < 0.0001);
    assert!((equal_power[0]).abs() < 0.0001);
    assert!((equal_power[480] - 0.5_f32.sqrt()).abs() < 0.001);
    assert!((equal_power[959] - 1.0).abs() < 0.0001);
}

#[test]
fn punch_crossfade_ramps_each_armed_track() {
    let (mut renderer, sink) = capture_renderer(2, 32, |recorder| {
        recorder.set_writable(true);
        recorder.set_input_available(true);
        recorder.set_arm(0, true).unwrap();
        recorder.set_punch_in(8);
        recorder.set_punch_out(24);
        recorder.set_auto_rec(true);
        recorder.set_record(true).unwrap();
        recorder.play();
    });

    render_capture(&mut renderer, 16, 1.0, 1.0);

    let writes = sink.writes();
    assert!(writes.len() > 1);
    assert!(writes[0].sample < writes.last().unwrap().sample);
    assert!(writes.iter().all(|write| write.track == 0));
}

#[test]
fn mute_solo_and_master_fader_do_not_change_capture_or_recorder_meters() {
    let (mut renderer, sink) = capture_renderer(2, 4, |recorder| {
        armed_for_capture(recorder);
    });
    {
        let mixer = renderer.mixer_mut();
        mixer.channels[0].mute = true;
        mixer.channels[1].solo = true;
        mixer.master_fader = 0.0;
    }

    render_capture(&mut renderer, 1, 0.5, -0.5);

    assert_eq!(sink.writes().len(), 2);
    assert!(renderer.meter_peaks()[0] > 0.4);
    assert!(renderer.meter_peaks()[1] > 0.4);
    assert_eq!(renderer.master_peaks(), [0.0, 0.0]);
}

#[test]
fn track_slip_edits_are_rejected_while_a_take_is_active() {
    let (mut renderer, _sink) = capture_renderer(2, 4, |recorder| {
        armed_for_capture(recorder);
    });

    assert!(renderer.set_track_slip_checked(0, 120).is_err());

    let mut state = renderer.recorder();
    state.stop();
    renderer.set_recorder_state(state);

    assert!(renderer.set_track_slip_checked(0, 120).is_ok());
}

#[test]
fn capture_write_error_stops_take_and_prevents_further_writes() {
    let mut recorder = RecorderState::new(2, 48_000);
    recorder.set_song_length(1_000);
    armed_for_capture(&mut recorder);
    let sink = FailingCaptureSink::default();
    sink.failing.store(true, Ordering::SeqCst);
    let mut renderer = PlaybackRenderer::new_with_capture_sink(
        Box::new(FakeWampleSource::new(vec![0; 2_000], 2)),
        recorder,
        MixerState::new(24, 48_000),
        Box::new(sink.clone()),
    );

    render_capture(&mut renderer, CAPTURE_BLOCK_WAMPLES, 0.5, -0.5);

    assert_eq!(renderer.recorder().transport, TransportState::Stopped);
    assert!(!renderer.recorder().recording);
    assert!(!renderer.recorder().record_ready);
    let written = sink.writes().len();
    let mut state = renderer.recorder();
    armed_for_capture(&mut state);
    renderer.set_recorder_state(state);
    render_capture(&mut renderer, 1, 0.5, -0.5);

    assert_eq!(sink.writes().len(), written);
    assert!(
        renderer
            .take_capture_sink_error()
            .is_some_and(|error| error.contains("injected"))
    );
}

#[test]
fn zero_length_song_can_be_recorded_into() {
    let (mut renderer, sink) = capture_renderer(2, 0, |recorder| {
        armed_for_capture(recorder);
    });

    assert!(
        renderer.recorder().recording,
        "a zero-length song should still arm capture"
    );

    render_capture(&mut renderer, 4, 0.25, 0.25);

    let captured: Vec<u32> = sink
        .writes()
        .into_iter()
        .map(|write| write.wample)
        .collect();
    assert_eq!(
        captured,
        vec![0, 0, 1, 1, 2, 2, 3, 3],
        "a zero-length song should capture audio past its end"
    );
    assert!(
        renderer.recorder().recording,
        "recording should continue past the end of a zero-length song"
    );
}

fn scrub_renderer(samples: Vec<i32>, start: u32) -> PlaybackRenderer {
    let tracks = 1;
    let total = samples.len() as u32 / tracks as u32;
    let mut recorder = RecorderState::new(tracks, 48_000);
    recorder.set_song_length(total);
    recorder.seek(start);
    PlaybackRenderer::new(
        Box::new(FakeWampleSource::new(samples, tracks)),
        recorder,
        MixerState::new(24, 48_000),
    )
}

#[test]
fn scrub_rate_stays_min_during_delay_then_ramps_to_max() {
    assert!((scrub_rate(0, 48_000) - SCRUB_MIN_RATE).abs() < 1e-9);
    let during_delay = (2.0 * 48_000.0) as u64;
    assert!((scrub_rate(during_delay, 48_000) - SCRUB_MIN_RATE).abs() < 1e-9);
    let delay_end = (SCRUB_RAMP_DELAY_SECONDS * 48_000.0) as u64;
    assert!((scrub_rate(delay_end, 48_000) - SCRUB_MIN_RATE).abs() < 1e-9);
    let mid = ((SCRUB_RAMP_DELAY_SECONDS + SCRUB_RAMP_HOLD_SECONDS / 2.0) * 48_000.0) as u64;
    let expected_mid = (SCRUB_MIN_RATE + SCRUB_MAX_RATE) / 2.0;
    assert!((scrub_rate(mid, 48_000) - expected_mid).abs() < 1e-6);
    let full = ((SCRUB_RAMP_DELAY_SECONDS + SCRUB_RAMP_HOLD_SECONDS) * 48_000.0) as u64;
    assert!((scrub_rate(full, 48_000) - SCRUB_MAX_RATE).abs() < 1e-9);
    assert!((scrub_rate(10_000_000, 48_000) - SCRUB_MAX_RATE).abs() < 1e-9);
}

#[test]
fn scrub_forward_advances_the_playhead_at_the_slow_crawl() {
    let samples: Vec<i32> = (0..48_000).collect();
    let mut renderer = scrub_renderer(samples, 0);
    renderer.start_scrub(ScrubDirection::Forward);

    let mut output = vec![0.0; 480 * 2];
    let rendered = renderer.render(480, &mut output);

    assert_eq!(rendered, 480);
    assert!(renderer.is_scrubbing());
    assert_eq!(renderer.recorder().transport, TransportState::Scrubbing);
    let position = renderer.recorder().position_wample;
    assert!(
        (40..60).contains(&position),
        "slow crawl moved to {position}"
    );
}

#[test]
fn scrub_backward_clamps_at_the_start_but_keeps_scrubbing() {
    let samples: Vec<i32> = (0..48_000).collect();
    let mut renderer = scrub_renderer(samples, 10);
    renderer.start_scrub(ScrubDirection::Backward);

    let mut output = vec![0.0; 480 * 2];
    renderer.render(480, &mut output);

    assert_eq!(renderer.recorder().position_wample, 0);
    assert!(renderer.is_scrubbing());
    assert_eq!(renderer.recorder().transport, TransportState::Scrubbing);
}

#[test]
fn scrub_interpolates_between_neighbouring_wamples() {
    let samples: Vec<i32> = (0..48_000).map(|index| index * 1_000).collect();
    let mut renderer = scrub_renderer(samples, 0);
    renderer.start_scrub(ScrubDirection::Forward);

    let mut output = vec![0.0; 2 * 2];
    renderer.render(2, &mut output);

    let first = output[0];
    let second = output[2];
    assert_eq!(first, 0.0);
    assert!(
        second > first,
        "interpolated frame should be above the origin"
    );
    let one_wample = 1_000.0 / 8_388_608.0 * 0.25;
    assert!(
        second < one_wample,
        "first step must interpolate below a full wample: {second} vs {one_wample}"
    );
}

#[test]
fn scrub_meters_track_audio_and_clear_after_release() {
    let samples = vec![8_000_000; 48_000];
    let mut renderer = scrub_renderer(samples, 1_000);
    renderer.start_scrub(ScrubDirection::Forward);

    let mut output = vec![0.0; 64 * 2];
    renderer.render(64, &mut output);
    assert!(
        renderer.meter_peaks().iter().any(|peak| *peak > 0.0),
        "scrub should drive the meters"
    );

    renderer.stop_scrub();
    assert!(!renderer.is_scrubbing());
    assert_eq!(renderer.recorder().transport, TransportState::Stopped);

    let mut tail = vec![1.0; 64 * 2];
    let rendered = renderer.render(64, &mut tail);
    assert_eq!(rendered, 0);
    assert!(tail.iter().all(|sample| *sample == 0.0));
    assert!(renderer.meter_peaks().iter().all(|peak| *peak == 0.0));
}

#[test]
fn scrub_direction_can_be_changed_without_restarting() {
    let samples: Vec<i32> = (0..48_000).collect();
    let mut renderer = scrub_renderer(samples, 1_000);
    renderer.start_scrub(ScrubDirection::Forward);
    let mut output = vec![0.0; 480 * 2];
    renderer.render(480, &mut output);
    let forward = renderer.recorder().position_wample;
    assert!(forward > 1_000);

    renderer.start_scrub(ScrubDirection::Backward);
    renderer.render(480, &mut output);
    let backward = renderer.recorder().position_wample;
    assert!(backward < forward, "reverse scrub should move back");
}

#[cfg(jack)]
#[test]
fn render_jack_keeps_loop_wrapped_position() {
    let (mut renderer, _sink) = capture_renderer(2, 8, |recorder| {
        recorder.set_loop(1, 4, true).unwrap();
        recorder.seek(3);
        recorder.play();
    });
    let silence = [0.0_f32; 4];
    let inputs = [silence.as_slice(), silence.as_slice()];
    let request = JackRenderRequest {
        frames: 4,
        transport_frame: 100,
        playing: true,
        all_input: false,
        inputs: &inputs,
    };
    let mut buffers = vec![vec![0.0_f32; 4]; JACK_TRACK_PORTS + 2];
    let mut outputs: Vec<&mut [f32]> = buffers
        .iter_mut()
        .map(|buffer| buffer.as_mut_slice())
        .collect();

    renderer.render_jack(&request, &mut outputs);

    assert_eq!(renderer.recorder().position_wample, 1);
}

#[test]
fn looped_playback_with_prefetch_wraps_without_stalling() {
    let mut renderer = renderer(vec![4_194_304, -4_194_304, 0], 1);
    let mut recorder = renderer.recorder();
    recorder.set_loop(0, 2, true).unwrap();
    renderer.set_recorder_state(recorder);
    renderer.enable_playback_prefetch(16);
    std::thread::sleep(std::time::Duration::from_millis(20));
    let mut output = vec![0.0; 12];

    let rendered = renderer.render(6, &mut output);

    assert_eq!(rendered, 6);
    assert!(renderer.take_playback_error().is_none());
    assert_eq!(renderer.recorder().position_wample, 0);
}
