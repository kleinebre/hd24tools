use super::*;
use crate::EqBand;
use crate::error::SectorError;
use crate::sector::SectorSource;
use crate::tests::support::{MemorySource, allocation, song, superblock};
use std::io::Cursor;

struct CountingSource {
    inner: MemorySource,
    reads: usize,
    writes: usize,
}

impl CountingSource {
    fn new(inner: MemorySource) -> Self {
        Self {
            inner,
            reads: 0,
            writes: 0,
        }
    }
}

impl SectorSource for CountingSource {
    fn sector_count(&self) -> u64 {
        self.inner.sector_count()
    }

    fn is_writable(&self) -> bool {
        self.inner.is_writable()
    }

    fn description(&self) -> &'static str {
        self.inner.description()
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        self.reads += 1;
        self.inner.read_sectors(start, buffer)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        self.writes += 1;
        self.inner.write_sectors(start, buffer)
    }
}

fn write_be_sample(buffer: &mut [u8], offset: usize, value: u32) {
    let bytes = value.to_be_bytes();
    buffer[offset..offset + 3].copy_from_slice(&bytes[1..4]);
}

fn decode_float_frames(bytes: &[u8]) -> Vec<(f32, f32)> {
    bytes[44..]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|frame| {
            let left = f32::from_le_bytes(frame[0..4].try_into().unwrap());
            let right = f32::from_le_bytes(frame[4..8].try_into().unwrap());
            (left, right)
        })
        .collect()
}

fn sine_source(frames: usize) -> MemorySource {
    let mut source = MemorySource::with_sectors(5);
    let block = source.block_mut(1, 3);
    let scale = 2f32.powi(23) - 1.0;
    for index in 0..frames {
        let phase = index as f32 / 48_000.0 * 2.0 * std::f32::consts::PI * 1_000.0;
        let sample = (phase.sin() * 0.1 * scale) as i32;
        let mut bytes = [0u8; 3];
        assert!(encode_be_sample(sample, 24, &mut bytes));
        block[index * 3..index * 3 + 3].copy_from_slice(&bytes);
    }
    source
}

fn normal_source() -> MemorySource {
    let mut source = MemorySource::with_sectors(5);
    let block = source.block_mut(1, 3);
    write_be_sample(block, 0, 0x01_0203);
    write_be_sample(block, 3, 0x04_0506);
    write_be_sample(block, 6, 0x07_0809);
    source
}

fn high_rate_source() -> MemorySource {
    let mut source = MemorySource::with_sectors(8);
    let block = source.block_mut(1, 6);
    write_be_sample(block, 0, 0x01_0203);
    write_be_sample(block, 3, 0x04_0506);
    write_be_sample(block, 6, 0x07_0809);
    write_be_sample(block, 9, 0x0a_0b0c);
    write_be_sample(block, 1536, 0x11_1213);
    write_be_sample(block, 1539, 0x14_1516);
    write_be_sample(block, 1542, 0x17_1819);
    write_be_sample(block, 1545, 0x1a_1b1c);
    source
}

#[test]
fn read_block_into_reuses_the_existing_buffer() {
    let audio =
        SongAudio::new(superblock(3), song(1, 48_000, 24, 3), allocation(&[(1, 1)])).unwrap();
    let mut source = normal_source();
    let mut buffer = vec![0u8; audio.block_bytes()];
    let buffer_ptr = buffer.as_ptr();

    audio.read_block_into(&mut source, 0, &mut buffer).unwrap();

    assert_eq!(buffer.as_ptr(), buffer_ptr);
    assert_eq!(&buffer[0..3], &[0x01, 0x02, 0x03]);
}

#[test]
fn reads_a_track_sample_directly_from_an_audio_block() {
    let audio =
        SongAudio::new(superblock(6), song(2, 88_200, 24, 4), allocation(&[(1, 1)])).unwrap();
    let mut source = high_rate_source();
    let block = audio.read_block(&mut source, 0).unwrap();

    assert_eq!(
        audio.block_track_sample(&block, 0, 0).unwrap(),
        &[0x01, 0x02, 0x03]
    );
    assert_eq!(
        audio.block_track_sample(&block, 0, 2).unwrap(),
        &[0x07, 0x08, 0x09]
    );
}

#[test]
fn normal_rate_geometry_is_derived_from_the_superblock() {
    let audio =
        SongAudio::new(superblock(3), song(1, 48_000, 24, 3), allocation(&[(1, 1)])).unwrap();

    assert_eq!(audio.physical_channels(), 1);
    assert_eq!(audio.logical_channels(), 1);
    assert_eq!(audio.chanmult(), 1);
    assert_eq!(audio.bits_per_sample(), 24);
    assert_eq!(audio.bytes_per_sample(), 3);
    assert_eq!(audio.block_bytes(), 1536);
    assert_eq!(audio.wamples_per_block(), 512);
    assert_eq!(audio.logical_samples_per_block(), 512);
    assert_eq!(audio.required_blocks(), 1);
    assert_eq!(audio.available_blocks(), 1);
    assert!(audio.is_complete());
}

#[test]
fn high_rate_geometry_doubles_logical_samples_per_block() {
    let audio =
        SongAudio::new(superblock(6), song(2, 88_200, 24, 4), allocation(&[(1, 1)])).unwrap();

    assert_eq!(audio.physical_channels(), 2);
    assert_eq!(audio.logical_channels(), 1);
    assert_eq!(audio.chanmult(), 2);
    assert_eq!(audio.block_bytes(), 3072);
    assert_eq!(audio.wamples_per_block(), 512);
    assert_eq!(audio.logical_samples_per_block(), 1024);
}

#[test]
fn reads_contiguous_normal_rate_samples() {
    let audio =
        SongAudio::new(superblock(3), song(1, 48_000, 24, 3), allocation(&[(1, 1)])).unwrap();
    let mut source = normal_source();

    let samples = audio.read_track_wamples(&mut source, 0, 0, 3).unwrap();
    assert_eq!(
        samples,
        [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09]
    );
}

#[test]
fn deinterlaces_high_rate_samples_in_time_order() {
    let audio =
        SongAudio::new(superblock(6), song(2, 88_200, 24, 4), allocation(&[(1, 1)])).unwrap();
    let mut source = high_rate_source();

    let samples = audio.read_track_wamples(&mut source, 0, 0, 4).unwrap();
    assert_eq!(
        samples,
        [
            0x01, 0x02, 0x03, 0x11, 0x12, 0x13, 0x04, 0x05, 0x06, 0x14, 0x15, 0x16, 0x07, 0x08,
            0x09, 0x17, 0x18, 0x19, 0x0a, 0x0b, 0x0c, 0x1a, 0x1b, 0x1c,
        ]
    );
}

#[test]
fn reads_wamples_into_reusable_buffers() {
    let audio =
        SongAudio::new(superblock(6), song(2, 88_200, 24, 4), allocation(&[(1, 1)])).unwrap();
    let mut source = high_rate_source();
    let mut cache = AudioBlockCache::new(&audio);
    let mut output = vec![0xaa; 3];

    audio
        .read_track_wamples_into(&mut source, 0, 0, 4, &mut cache, &mut output)
        .unwrap();

    assert_eq!(
        output,
        [
            0x01, 0x02, 0x03, 0x11, 0x12, 0x13, 0x04, 0x05, 0x06, 0x14, 0x15, 0x16, 0x07, 0x08,
            0x09, 0x17, 0x18, 0x19, 0x0a, 0x0b, 0x0c, 0x1a, 0x1b, 0x1c,
        ]
    );
    let capacity = output.capacity();

    audio
        .read_track_wamples_into(&mut source, 0, 1, 1, &mut cache, &mut output)
        .unwrap();

    assert_eq!(output, [0x04, 0x05, 0x06, 0x14, 0x15, 0x16]);
    assert_eq!(output.len(), 6);
    assert_eq!(output.capacity(), capacity);
}

#[test]
fn caches_the_audio_block_across_tracks() {
    let audio =
        SongAudio::new(superblock(3), song(4, 48_000, 24, 4), allocation(&[(1, 1)])).unwrap();
    let mut source = CountingSource::new(normal_source());
    let mut cache = AudioBlockCache::new(&audio);
    let mut output = Vec::new();

    for track in 0..4 {
        audio
            .read_track_wamples_into(&mut source, track, 0, 3, &mut cache, &mut output)
            .unwrap();
    }

    assert_eq!(source.reads, 1);
}

#[test]
fn writes_normal_rate_wav_with_converted_pcm() {
    let audio =
        SongAudio::new(superblock(3), song(1, 48_000, 24, 3), allocation(&[(1, 1)])).unwrap();
    let mut source = normal_source();

    let cursor = audio
        .write_track_wav(&mut source, 0, 24, Cursor::new(Vec::new()))
        .unwrap();
    let output = cursor.into_inner();

    assert_eq!(output.len(), 44 + 9);
    assert_eq!(&output[0..4], b"RIFF");
    assert_eq!(&output[36..40], b"data");
    assert_eq!(
        &output[44..],
        &[0x03, 0x02, 0x01, 0x06, 0x05, 0x04, 0x09, 0x08, 0x07]
    );
}

#[test]
fn writes_high_rate_wav_in_deinterlaced_order() {
    let audio =
        SongAudio::new(superblock(6), song(2, 88_200, 24, 4), allocation(&[(1, 1)])).unwrap();
    let mut source = high_rate_source();

    let cursor = audio
        .write_track_wav(&mut source, 0, 24, Cursor::new(Vec::new()))
        .unwrap();
    let output = cursor.into_inner();

    assert_eq!(output.len(), 44 + 24);
    assert_eq!(
        &output[44..],
        &[
            0x03, 0x02, 0x01, 0x13, 0x12, 0x11, 0x06, 0x05, 0x04, 0x16, 0x15, 0x14, 0x09, 0x08,
            0x07, 0x19, 0x18, 0x17, 0x0c, 0x0b, 0x0a, 0x1c, 0x1b, 0x1a,
        ]
    );
}

#[test]
fn converts_to_16_and_32_bit_wav_output() {
    let audio =
        SongAudio::new(superblock(3), song(1, 48_000, 24, 1), allocation(&[(1, 1)])).unwrap();
    let mut source = normal_source();

    let output = audio
        .write_track_wav(&mut source, 0, 16, Cursor::new(Vec::new()))
        .unwrap()
        .into_inner();
    assert_eq!(&output[44..], &[0x02, 0x01]);

    let output = audio
        .write_track_wav(&mut source, 0, 32, Cursor::new(Vec::new()))
        .unwrap()
        .into_inner();
    assert_eq!(&output[44..], &[0x00, 0x03, 0x02, 0x01]);
}

#[test]
fn writes_a_wample_range_with_a_custom_sample_rate() {
    let audio =
        SongAudio::new(superblock(3), song(1, 48_000, 24, 3), allocation(&[(1, 1)])).unwrap();
    let mut source = normal_source();

    let output = audio
        .write_track_wav_range(
            &mut source,
            0,
            WavRange {
                start_wample: 1,
                count: 2,
                output_bits: 24,
                sample_rate: 96_000,
            },
            Cursor::new(Vec::new()),
        )
        .unwrap()
        .into_inner();

    assert_eq!(output.len(), 44 + 6);
    assert_eq!(&output[24..28], &96_000u32.to_le_bytes());
    assert_eq!(&output[44..], &[0x06, 0x05, 0x04, 0x09, 0x08, 0x07]);
}

#[test]
fn rejects_invalid_ranges_and_rates_for_range_writer() {
    let audio =
        SongAudio::new(superblock(3), song(1, 48_000, 24, 3), allocation(&[(1, 1)])).unwrap();
    let mut source = normal_source();

    assert!(matches!(
        audio.write_track_wav_range(
            &mut source,
            0,
            WavRange {
                start_wample: 2,
                count: 2,
                output_bits: 24,
                sample_rate: 48_000,
            },
            Cursor::new(Vec::new()),
        ),
        Err(AudioError::RangeOutOfRange { .. })
    ));
    assert!(matches!(
        audio.write_track_wav_range(
            &mut source,
            0,
            WavRange {
                start_wample: 0,
                count: 1,
                output_bits: 24,
                sample_rate: 0,
            },
            Cursor::new(Vec::new()),
        ),
        Err(AudioError::InvalidGeometry(_))
    ));
}

#[test]
fn builds_block_sectors_across_allocation_entries() {
    let audio = SongAudio::new(
        superblock(3),
        song(1, 48_000, 24, 1025),
        allocation(&[(1, 2), (10, 2)]),
    )
    .unwrap();

    assert_eq!(audio.required_blocks(), 3);
    assert_eq!(audio.available_blocks(), 3);
    assert_eq!(audio.block_sectors(), &[1, 4, 10]);
}

#[test]
fn reports_incomplete_songs() {
    let audio = SongAudio::new(
        superblock(3),
        song(1, 48_000, 24, 513),
        allocation(&[(1, 1)]),
    )
    .unwrap();

    assert_eq!(audio.required_blocks(), 2);
    assert_eq!(audio.available_blocks(), 1);
    assert!(!audio.is_complete());

    let mut source = normal_source();
    assert!(matches!(
        audio.read_block(&mut source, 1),
        Err(AudioError::IncompleteSong { .. })
    ));
    assert!(matches!(
        audio.write_track_wav(&mut source, 0, 24, Cursor::new(Vec::new())),
        Err(AudioError::IncompleteSong { .. })
    ));
}

#[test]
fn rejects_out_of_range_tracks_blocks_and_samples() {
    let audio =
        SongAudio::new(superblock(3), song(1, 48_000, 24, 3), allocation(&[(1, 1)])).unwrap();
    let mut source = normal_source();

    assert!(matches!(
        audio.read_track_wamples(&mut source, 1, 0, 1),
        Err(AudioError::TrackOutOfRange { .. })
    ));
    assert!(matches!(
        audio.read_block(&mut source, 1),
        Err(AudioError::BlockOutOfRange { .. })
    ));
    assert!(matches!(
        audio.read_track_wamples(&mut source, 0, 0, 4),
        Err(AudioError::RangeOutOfRange { .. })
    ));
    assert!(matches!(
        audio.read_track_wamples(&mut source, 0, 4, 0),
        Err(AudioError::RangeOutOfRange { .. })
    ));
    assert!(matches!(
        audio.write_track_wav(&mut source, 0, 8, Cursor::new(Vec::new())),
        Err(AudioError::UnsupportedBitDepth(8))
    ));
}

#[test]
fn rejects_invalid_song_geometry() {
    assert!(matches!(
        SongAudio::new(superblock(3), song(0, 48_000, 24, 1), allocation(&[])),
        Err(AudioError::InvalidGeometry(_))
    ));
    assert!(matches!(
        SongAudio::new(superblock(3), song(1, 0, 24, 1), allocation(&[])),
        Err(AudioError::InvalidGeometry(_))
    ));
    assert!(matches!(
        SongAudio::new(superblock(3), song(3, 88_200, 24, 1), allocation(&[])),
        Err(AudioError::InvalidGeometry(_))
    ));
    assert!(matches!(
        SongAudio::new(superblock(3), song(1, 88_200, 24, 1), allocation(&[])),
        Err(AudioError::InvalidGeometry(_))
    ));

    let mut broken = superblock(3);
    broken.audio_block_sectors = 0;
    assert!(matches!(
        SongAudio::new(broken, song(1, 48_000, 24, 1), allocation(&[])),
        Err(AudioError::InvalidGeometry(_))
    ));
}

#[test]
fn writes_normal_rate_wamples_without_touching_other_tracks() {
    let audio =
        SongAudio::new(superblock(6), song(2, 48_000, 24, 3), allocation(&[(1, 1)])).unwrap();
    let mut source = MemorySource::with_sectors(7);
    source.block_mut(1, 6).fill(0x5a);
    let before = source.block_mut(1, 6).to_vec();

    audio
        .write_track_wamples(&mut source, 1, 0, &[0x01_0203, 0x04_0506])
        .unwrap();

    let block = source.block_mut(1, 6);
    assert_eq!(&block[..1536], &before[..1536]);
    assert_eq!(block[1536..1539], [0x01, 0x02, 0x03]);
    assert_eq!(block[1539..1542], [0x04, 0x05, 0x06]);
}

#[test]
fn writes_high_rate_wamples_in_deinterlaced_halves() {
    let audio =
        SongAudio::new(superblock(6), song(2, 88_200, 24, 4), allocation(&[(1, 1)])).unwrap();
    let mut source = MemorySource::with_sectors(7);

    audio
        .write_track_wamples(&mut source, 0, 0, &[1, 2, 3, 4, 5, 6, 7, 8])
        .unwrap();

    let samples = audio.read_track_wamples(&mut source, 0, 0, 4).unwrap();
    assert_eq!(
        samples,
        [
            0, 0, 1, 0, 0, 2, 0, 0, 3, 0, 0, 4, 0, 0, 5, 0, 0, 6, 0, 0, 7, 0, 0, 8,
        ]
    );
}

#[test]
fn writes_high_rate_wamples_at_nonzero_offset() {
    let audio =
        SongAudio::new(superblock(6), song(2, 88_200, 24, 4), allocation(&[(1, 1)])).unwrap();
    let mut source = MemorySource::with_sectors(7);
    source.block_mut(1, 6).fill(0x5a);

    audio
        .write_track_wamples(&mut source, 0, 1, &[1, 2, 3, 4])
        .unwrap();

    let block = source.block_mut(1, 6);
    assert_eq!(&block[..3], &[0x5a, 0x5a, 0x5a]);
    assert_eq!(block[3..9], [0, 0, 1, 0, 0, 3]);
    assert_eq!(&block[9..12], &[0x5a, 0x5a, 0x5a]);
    assert_eq!(&block[1536..1539], &[0x5a, 0x5a, 0x5a]);
    assert_eq!(block[1539..1545], [0, 0, 2, 0, 0, 4]);
    assert_eq!(&block[1545..1548], &[0x5a, 0x5a, 0x5a]);
}

#[test]
fn rejects_unpaired_high_rate_samples() {
    let audio =
        SongAudio::new(superblock(6), song(2, 88_200, 24, 4), allocation(&[(1, 1)])).unwrap();
    let mut source = MemorySource::with_sectors(7);

    assert!(matches!(
        audio.write_track_wamples(&mut source, 0, 0, &[1, 2, 3]),
        Err(AudioError::InvalidGeometry(_))
    ));
}

#[test]
fn silences_selected_track_and_preserves_other_tracks() {
    let audio =
        SongAudio::new(superblock(6), song(2, 48_000, 24, 3), allocation(&[(1, 1)])).unwrap();
    let mut source = MemorySource::with_sectors(7);
    source.block_mut(1, 6).fill(0x5a);

    audio.silence_track_wamples(&mut source, 1, 0, 2).unwrap();

    let block = source.block_mut(1, 6);
    assert!(block[..1536].iter().all(|byte| *byte == 0x5a));
    assert!(block[1536..1542].iter().all(|byte| *byte == 0));
    assert_eq!(block[1542], 0x5a);
}

#[test]
fn silences_high_rate_track_in_both_halves() {
    let audio =
        SongAudio::new(superblock(6), song(2, 88_200, 24, 4), allocation(&[(1, 1)])).unwrap();
    let mut source = MemorySource::with_sectors(7);
    source.block_mut(1, 6).fill(0x5a);

    audio.silence_track_wamples(&mut source, 0, 1, 2).unwrap();

    let block = source.block_mut(1, 6);
    assert!(block[..3].iter().all(|byte| *byte == 0x5a));
    assert!(block[3..9].iter().all(|byte| *byte == 0));
    assert_eq!(block[9], 0x5a);
    assert!(block[1536..1539].iter().all(|byte| *byte == 0x5a));
    assert!(block[1539..1545].iter().all(|byte| *byte == 0));
    assert_eq!(block[1545], 0x5a);
}

#[test]
fn mixdown_export_applies_pan_after_global_bypass_cleared() {
    let audio =
        SongAudio::new(superblock(3), song(1, 48_000, 24, 3), allocation(&[(1, 1)])).unwrap();
    let mut source = normal_source();
    let mut mixer = MixerState::new(1, 48_000);
    mixer.set_bypass(false).unwrap();
    mixer.set_pan(0, -1.0).unwrap();

    let cursor = audio
        .write_mixdown_wav_range_with_mixer(
            &mut source,
            WavRange {
                start_wample: 0,
                count: 3,
                output_bits: 32,
                sample_rate: 48_000,
            },
            Cursor::new(Vec::new()),
            &mut TransferMonitor::none(),
            &mixer,
        )
        .unwrap();
    let frames = decode_float_frames(&cursor.into_inner());
    let scale = 2f32.powi(23);
    let expected = [0x01_0203u32, 0x04_0506, 0x07_0809].map(|value| value as f32 / scale);

    assert_eq!(frames.len(), 3);
    for ((left, right), expected_left) in frames.into_iter().zip(expected) {
        assert!((left - expected_left).abs() < 0.0001);
        assert!(right.abs() < 0.0001);
    }
}

#[test]
fn mixdown_export_applies_eq_after_global_bypass_cleared() {
    let audio = SongAudio::new(
        superblock(3),
        song(1, 48_000, 24, 512),
        allocation(&[(1, 1)]),
    )
    .unwrap();
    let peak = |gain_db: f32| {
        let mut source = sine_source(512);
        let mut mixer = MixerState::new(1, 48_000);
        mixer.set_bypass(false).unwrap();
        mixer
            .set_eq(
                0,
                0,
                EqBand {
                    enabled: true,
                    frequency: 1_000.0,
                    gain_db,
                    q: 1.0,
                },
            )
            .unwrap();
        let cursor = audio
            .write_mixdown_wav_range_with_mixer(
                &mut source,
                WavRange {
                    start_wample: 0,
                    count: 512,
                    output_bits: 32,
                    sample_rate: 48_000,
                },
                Cursor::new(Vec::new()),
                &mut TransferMonitor::none(),
                &mixer,
            )
            .unwrap();
        decode_float_frames(&cursor.into_inner())
            .into_iter()
            .map(|(_, right)| right.abs())
            .fold(0.0f32, f32::max)
    };

    let plain = peak(0.0);
    let boosted = peak(12.0);

    assert!(
        boosted > plain * 1.5,
        "EQ boost should raise mixdown peak: {boosted} vs {plain}"
    );
}

#[test]
fn rejects_invalid_silence_ranges() {
    let audio =
        SongAudio::new(superblock(6), song(2, 48_000, 24, 3), allocation(&[(1, 1)])).unwrap();
    let mut source = MemorySource::with_sectors(7);

    assert!(matches!(
        audio.silence_track_wamples(&mut source, 2, 0, 1),
        Err(AudioError::TrackOutOfRange {
            track: 2,
            tracks: 2
        })
    ));
    assert!(matches!(
        audio.silence_track_wamples(&mut source, 0, 2, 2),
        Err(AudioError::RangeOutOfRange {
            start: 2,
            count: 2,
            total: 3
        })
    ));
}

#[test]
fn write_block_wamples_combines_track_writes_into_one_block_write() {
    let audio =
        SongAudio::new(superblock(3), song(2, 48_000, 24, 8), allocation(&[(1, 1)])).unwrap();
    let mut source = CountingSource::new(MemorySource::with_sectors(5));
    let first = [1_000_000, 2_000_000];
    let second = [-1_000_000];
    let writes = [
        TrackWampleWrite {
            track: 0,
            start_wample: 1,
            samples: &first,
        },
        TrackWampleWrite {
            track: 1,
            start_wample: 0,
            samples: &second,
        },
    ];

    audio.write_block_wamples(&mut source, 0, &writes).unwrap();

    assert_eq!(source.reads, 1);
    assert_eq!(source.writes, 1);
    let bytes = source.inner.block_mut(1, 3);
    assert_eq!(decode_be_sample(&bytes[3..6], 24), Some(1_000_000));
    assert_eq!(decode_be_sample(&bytes[6..9], 24), Some(2_000_000));
    assert_eq!(decode_be_sample(&bytes[768..771], 24), Some(-1_000_000));
}

#[test]
fn write_block_wamples_applies_channel_multiplier() {
    let audio =
        SongAudio::new(superblock(3), song(4, 96_000, 24, 8), allocation(&[(1, 1)])).unwrap();
    let mut source = CountingSource::new(MemorySource::with_sectors(5));
    let samples = [1_234_567, 1_234_567, -2_345_678, -2_345_678];
    let writes = [TrackWampleWrite {
        track: 0,
        start_wample: 0,
        samples: &samples,
    }];

    audio.write_block_wamples(&mut source, 0, &writes).unwrap();

    let bytes = source.inner.block_mut(1, 3);
    assert_eq!(decode_be_sample(&bytes[0..3], 24), Some(1_234_567));
    assert_eq!(decode_be_sample(&bytes[3..6], 24), Some(-2_345_678));
    assert_eq!(decode_be_sample(&bytes[384..387], 24), Some(1_234_567));
    assert_eq!(decode_be_sample(&bytes[387..390], 24), Some(-2_345_678));
}

#[test]
fn write_block_wamples_rejects_ranges_crossing_a_block() {
    let audio = SongAudio::new(
        superblock(3),
        song(2, 48_000, 24, 300),
        allocation(&[(1, 1)]),
    )
    .unwrap();
    let mut source = MemorySource::with_sectors(5);
    let samples = [1, 2];
    let start_wample = audio.wamples_per_block() - 1;
    let writes = [TrackWampleWrite {
        track: 0,
        start_wample,
        samples: &samples,
    }];

    let err = audio
        .write_block_wamples(&mut source, 0, &writes)
        .unwrap_err();
    assert!(matches!(err, AudioError::InvalidGeometry(_)), "{err:?}");
}

#[test]
fn write_block_wamples_writes_at_absolute_wample_inside_nonzero_block() {
    let audio = SongAudio::new(
        superblock(3),
        song(2, 48_000, 24, 512),
        allocation(&[(1, 2)]),
    )
    .unwrap();
    let wamples_per_block = audio.wamples_per_block();
    assert_eq!(wamples_per_block, 256);
    let mut source = MemorySource::with_sectors(8);
    let samples = [-4_000_000];
    let writes = [TrackWampleWrite {
        track: 0,
        start_wample: wamples_per_block + 1,
        samples: &samples,
    }];

    audio.write_block_wamples(&mut source, 1, &writes).unwrap();

    let bytes = source.block_mut(4, 3);
    assert_eq!(decode_be_sample(&bytes[3..6], 24), Some(-4_000_000));
    assert_eq!(decode_be_sample(&bytes[0..3], 24), Some(0));
}

#[test]
fn reads_track_wamples_across_audio_blocks() {
    let probe =
        SongAudio::new(superblock(3), song(2, 48_000, 24, 1), allocation(&[(1, 1)])).unwrap();
    let wamples_per_block = probe.wamples_per_block();
    let mut source = MemorySource::with_sectors(8);
    write_be_sample(source.block_mut(1, 3), 0, 0x01_0203);
    write_be_sample(source.block_mut(4, 3), 0, 0x04_0506);
    let audio = SongAudio::new(
        superblock(3),
        song(2, 48_000, 24, wamples_per_block * 2),
        allocation(&[(1, 2)]),
    )
    .unwrap();

    let bytes = audio
        .read_track_wamples(&mut source, 0, 0, wamples_per_block * 2)
        .unwrap();

    assert_eq!(bytes.len(), wamples_per_block as usize * 6);
    assert_eq!(&bytes[0..3], &[0x01, 0x02, 0x03]);
    assert_eq!(
        &bytes[wamples_per_block as usize * 3..][..3],
        &[0x04, 0x05, 0x06]
    );
}
