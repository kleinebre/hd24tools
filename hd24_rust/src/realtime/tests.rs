use super::{CaptureWriter, RingCaptureSink};
use crate::playback::{CaptureSink, CapturedWample};
use crate::realtime_ring::FrameRing;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct RecordingState {
    writes: Vec<CapturedWample>,
    flushes: usize,
}

#[derive(Clone, Default)]
struct RecordingSink {
    state: Arc<Mutex<RecordingState>>,
}

impl RecordingSink {
    fn state(&self) -> Arc<Mutex<RecordingState>> {
        Arc::clone(&self.state)
    }
}

impl CaptureSink for RecordingSink {
    fn write(&mut self, wample: u32, track: usize, sample: i32) {
        self.state.lock().unwrap().writes.push(CapturedWample {
            wample,
            track,
            sample,
        });
    }

    fn flush(&mut self) {
        self.state.lock().unwrap().flushes += 1;
    }
}

#[test]
fn ring_capture_sink_enqueues_samples_without_disk_io() {
    let (producer, mut consumer) = FrameRing::<CapturedWample>::try_new(
        4,
        CapturedWample {
            wample: 0,
            track: 0,
            sample: 0,
        },
    )
    .unwrap()
    .split();
    let mut sink = RingCaptureSink::new(producer);

    sink.write(10, 2, 123);
    sink.write(11, 2, 456);

    assert_eq!(sink.take_error(), None);
    assert_eq!(
        consumer.try_pop(),
        Some(CapturedWample {
            wample: 10,
            track: 2,
            sample: 123,
        })
    );
    assert_eq!(
        consumer.try_pop(),
        Some(CapturedWample {
            wample: 11,
            track: 2,
            sample: 456,
        })
    );
}

#[test]
fn ring_capture_sink_reports_overrun_and_keeps_first_error() {
    let (producer, mut consumer) = FrameRing::<CapturedWample>::try_new(
        1,
        CapturedWample {
            wample: 0,
            track: 0,
            sample: 0,
        },
    )
    .unwrap()
    .split();
    let mut sink = RingCaptureSink::new(producer);

    sink.write(1, 0, 10);
    sink.write(2, 0, 20);
    sink.write(3, 0, 30);

    assert_eq!(sink.take_error().as_deref(), Some("HD_IS_TOO_SLOW"));
    assert_eq!(sink.take_error(), None);
    assert_eq!(sink.overruns(), 2);
    assert_eq!(
        consumer.try_pop(),
        Some(CapturedWample {
            wample: 1,
            track: 0,
            sample: 10,
        })
    );
    assert_eq!(consumer.try_pop(), None);
}

#[test]
fn capture_writer_drains_ring_into_sink_and_flushes_on_request() {
    let (producer, consumer) = FrameRing::<CapturedWample>::try_new(
        8,
        CapturedWample {
            wample: 0,
            track: 0,
            sample: 0,
        },
    )
    .unwrap()
    .split();
    let mut sink = RingCaptureSink::new(producer);
    let inner = RecordingSink::default();
    let state = inner.state();
    let mut writer = CaptureWriter::spawn(
        consumer,
        Arc::new(Mutex::new(inner)),
        sink.flush_signal(),
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
    );

    sink.write(0, 1, 100);
    sink.write(1, 1, 200);
    sink.flush();
    writer.flush_and_wait().unwrap();

    let guard = state.lock().unwrap();
    assert_eq!(guard.writes.len(), 2);
    assert!(guard.flushes >= 1);
    drop(guard);
    writer.stop().unwrap();
}

#[test]
fn capture_writer_stop_flushes_remaining_writes() {
    let (producer, consumer) = FrameRing::<CapturedWample>::try_new(
        8,
        CapturedWample {
            wample: 0,
            track: 0,
            sample: 0,
        },
    )
    .unwrap()
    .split();
    let mut sink = RingCaptureSink::new(producer);
    let inner = RecordingSink::default();
    let state = inner.state();
    let mut writer = CaptureWriter::spawn(
        consumer,
        Arc::new(Mutex::new(inner)),
        sink.flush_signal(),
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
    );

    sink.write(5, 0, 999);
    writer.stop().unwrap();

    let guard = state.lock().unwrap();
    assert_eq!(guard.writes.len(), 1);
    assert_eq!(guard.writes[0].wample, 5);
    assert!(guard.flushes >= 1);
}

#[test]
fn capture_writer_surfaces_sink_errors() {
    #[derive(Default)]
    struct ErrorSink {
        flushed: usize,
    }
    impl CaptureSink for ErrorSink {
        fn write(&mut self, _wample: u32, _track: usize, _sample: i32) {}
        fn flush(&mut self) {
            self.flushed += 1;
        }
        fn take_error(&mut self) -> Option<String> {
            if self.flushed > 0 {
                Some("disk write failed".to_owned())
            } else {
                None
            }
        }
    }

    let (producer, consumer) = FrameRing::<CapturedWample>::try_new(
        4,
        CapturedWample {
            wample: 0,
            track: 0,
            sample: 0,
        },
    )
    .unwrap()
    .split();
    let mut sink = RingCaptureSink::new(producer);
    let mut writer = CaptureWriter::spawn(
        consumer,
        Arc::new(Mutex::new(ErrorSink::default())),
        sink.flush_signal(),
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
    );
    sink.write(1, 0, 1);
    sink.flush();
    writer.flush_and_wait().unwrap();
    assert_eq!(writer.take_error().as_deref(), Some("disk write failed"));
    assert_eq!(writer.take_error(), None);
    writer.stop().unwrap();
}

#[test]
fn playback_prefetcher_fills_ring() {
    use super::PlaybackPrefetcher;
    use crate::playback::{PlaybackError, WampleSource};
    struct Src;
    impl WampleSource for Src {
        fn tracks(&self) -> usize {
            2
        }
        fn bits(&self) -> u16 {
            24
        }
        fn sample_rate(&self) -> u32 {
            48000
        }
        fn wamples(&self) -> u32 {
            8
        }
        fn read_wample(&mut self, track: usize, wample: u32) -> Result<Vec<u8>, PlaybackError> {
            let v = (wample as i32 + track as i32 * 10) * 1000;
            let mut b = vec![0u8; 3];
            crate::pcm::encode_be_sample(v, 24, &mut b);
            Ok(b)
        }
    }
    let ring = crate::audio_frame_ring::AudioFrameRing::try_new(8, 2).unwrap();
    let (p, mut c) = ring.split();
    let mut pf = PlaybackPrefetcher::spawn(Box::new(Src), p, 0, 0);
    let mut out = [0.0f32; 2];
    let mut w = 0u32;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while std::time::Instant::now() < deadline {
        if c.try_pop_frame(&mut w, &mut 0u64, &mut out) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(out[0] != 0.0 || out[1] != 0.0);
    pf.stop().unwrap();
}

#[test]
fn playback_prefetcher_seek_discards_stale_frames() {
    use super::PlaybackPrefetcher;
    use crate::playback::{PlaybackError, WampleSource};
    struct Src;
    impl WampleSource for Src {
        fn tracks(&self) -> usize {
            1
        }
        fn bits(&self) -> u16 {
            24
        }
        fn sample_rate(&self) -> u32 {
            48000
        }
        fn wamples(&self) -> u32 {
            100000
        }
        fn read_wample(&mut self, _track: usize, wample: u32) -> Result<Vec<u8>, PlaybackError> {
            let mut b = vec![0u8; 3];
            crate::pcm::encode_be_sample(wample as i32, 24, &mut b);
            Ok(b)
        }
    }
    let (p, mut c) = crate::audio_frame_ring::AudioFrameRing::try_new(64, 1)
        .unwrap()
        .split();
    let mut pf = PlaybackPrefetcher::spawn(Box::new(Src), p, 0, 0);
    std::thread::sleep(std::time::Duration::from_millis(20));
    pf.seek(5000, 1);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let mut saw_seeked = false;
    while std::time::Instant::now() < deadline {
        let mut out = [0.0f32; 1];
        let mut w = 0u32;
        let mut g = 0u64;
        if c.try_pop_frame(&mut w, &mut g, &mut out) {
            if g == 1 && w >= 5000 {
                saw_seeked = true;
                break;
            }
        } else {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    assert!(saw_seeked);
    pf.stop().unwrap();
}

#[test]
fn capture_writer_forwards_locate_edits() {
    #[derive(Default)]
    struct LocateSink {
        edits: std::sync::Mutex<Vec<(usize, u32)>>,
    }
    impl CaptureSink for LocateSink {
        fn write(&mut self, _wample: u32, _track: usize, _sample: i32) {}
        fn stage_locate_edit(&mut self, index: usize, wamples: u32) {
            self.edits.lock().unwrap().push((index, wamples));
        }
    }
    let (ring_sink, consumer) = RingCaptureSink::from_ring(
        FrameRing::try_new(
            8,
            CapturedWample {
                wample: 0,
                track: 0,
                sample: 0,
            },
        )
        .unwrap(),
    );
    let sink = Arc::new(Mutex::new(LocateSink::default()));
    let sink_clone = Arc::clone(&sink);
    let mut writer = CaptureWriter::spawn(
        consumer,
        sink,
        ring_sink.flush_signal(),
        ring_sink.locate_edits(),
    );
    let mut rs = ring_sink;
    rs.stage_locate_edit(7, 1234);
    rs.flush();
    writer.flush_and_wait().unwrap();
    writer.stop().unwrap();
    let edits = sink_clone.lock().unwrap().edits.lock().unwrap().clone();
    assert_eq!(edits, vec![(7, 1234)]);
}

#[test]
fn playback_prefetcher_uses_read_frame_f32() {
    use super::PlaybackPrefetcher;
    use crate::playback::{PlaybackError, WampleSource};
    struct Src {
        frame_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }
    impl WampleSource for Src {
        fn tracks(&self) -> usize {
            2
        }
        fn bits(&self) -> u16 {
            24
        }
        fn sample_rate(&self) -> u32 {
            48000
        }
        fn wamples(&self) -> u32 {
            4
        }
        fn read_wample(&mut self, _track: usize, _wample: u32) -> Result<Vec<u8>, PlaybackError> {
            Err(PlaybackError::InvalidWample)
        }
        fn read_frame_f32(
            &mut self,
            wample: u32,
            out: &mut [f32],
            scale: f32,
        ) -> Result<(), PlaybackError> {
            self.frame_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            for (track, sample) in out.iter_mut().enumerate() {
                *sample = (wample as i32 * 10 + track as i32) as f32 / scale;
            }
            Ok(())
        }
    }
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (p, mut c) = crate::audio_frame_ring::AudioFrameRing::try_new(8, 2)
        .unwrap()
        .split();
    let mut pf = PlaybackPrefetcher::spawn(
        Box::new(Src {
            frame_calls: calls.clone(),
        }),
        p,
        0,
        0,
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let mut got = 0;
    while std::time::Instant::now() < deadline && got < 2 {
        let mut out = [0.0f32; 2];
        let mut w = 0u32;
        let mut g = 0u64;
        if c.try_pop_frame(&mut w, &mut g, &mut out) {
            got += 1;
        } else {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    pf.stop().unwrap();
    assert!(got >= 2);
    assert!(calls.load(std::sync::atomic::Ordering::SeqCst) >= 2);
}
