use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::playback::{CaptureSink, CapturedWample};
use crate::realtime_ring::{FrameRing, FrameRingConsumer, FrameRingProducer};

pub struct RingCaptureSink {
    producer: FrameRingProducer<CapturedWample>,
    flush_requested: Arc<AtomicU64>,
    locate_edits: Arc<Mutex<Vec<(usize, u32)>>>,
    overruns: u64,
    first_error: Option<String>,
}

impl RingCaptureSink {
    pub fn new(producer: FrameRingProducer<CapturedWample>) -> Self {
        Self {
            producer,
            flush_requested: Arc::new(AtomicU64::new(0)),
            locate_edits: Arc::new(Mutex::new(Vec::new())),
            overruns: 0,
            first_error: None,
        }
    }

    pub fn overruns(&self) -> u64 {
        self.overruns
    }

    pub fn flush_signal(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.flush_requested)
    }

    pub fn locate_edits(&self) -> Arc<Mutex<Vec<(usize, u32)>>> {
        Arc::clone(&self.locate_edits)
    }

    pub fn from_ring(ring: FrameRing<CapturedWample>) -> (Self, FrameRingConsumer<CapturedWample>) {
        let (producer, consumer) = ring.split();
        (Self::new(producer), consumer)
    }
}

impl CaptureSink for RingCaptureSink {
    fn write(&mut self, wample: u32, track: usize, sample: i32) {
        let frame = CapturedWample {
            wample,
            track,
            sample,
        };
        if self.producer.try_push(frame).is_err() {
            self.overruns += 1;
            self.first_error
                .get_or_insert_with(|| "HD_IS_TOO_SLOW".to_owned());
        }
    }

    fn flush(&mut self) {
        self.flush_requested.fetch_add(1, Ordering::SeqCst);
    }

    fn stage_locate_edit(&mut self, index: usize, wamples: u32) {
        if let Ok(mut edits) = self.locate_edits.lock() {
            edits.push((index, wamples));
        } else if self.first_error.is_none() {
            self.first_error = Some("locate edit lock poisoned".to_owned());
        }
    }

    fn take_error(&mut self) -> Option<String> {
        self.first_error.take()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureWriterCommand {
    Run,
    Stop,
}

struct FlushState {
    completed: u64,
}

pub struct CaptureWriter {
    command: Arc<Mutex<CaptureWriterCommand>>,
    flush_requested: Arc<AtomicU64>,
    flush_state: Arc<(Mutex<FlushState>, Condvar)>,
    error: Arc<Mutex<Option<String>>>,
    handle: Option<JoinHandle<()>>,
}

impl CaptureWriter {
    pub fn spawn(
        mut consumer: FrameRingConsumer<CapturedWample>,
        sink: Arc<Mutex<dyn CaptureSink>>,
        flush_requested: Arc<AtomicU64>,
        locate_edits: Arc<Mutex<Vec<(usize, u32)>>>,
    ) -> Self {
        let command = Arc::new(Mutex::new(CaptureWriterCommand::Run));
        let command_clone = Arc::clone(&command);
        let flush_state = Arc::new((Mutex::new(FlushState { completed: 0 }), Condvar::new()));
        let flush_state_clone = Arc::clone(&flush_state);
        let error = Arc::new(Mutex::new(None));
        let error_clone = Arc::clone(&error);
        let flush_requested_clone = Arc::clone(&flush_requested);
        let locate_edits_clone = Arc::clone(&locate_edits);
        let handle = thread::spawn(move || {
            let mut seen_flush_requests = 0u64;
            loop {
                if let Ok(mut edits) = locate_edits_clone.lock()
                    && !edits.is_empty()
                {
                    let pending = std::mem::take(&mut *edits);
                    if let Ok(mut guard) = sink.lock() {
                        for (index, wamples) in pending {
                            guard.stage_locate_edit(index, wamples);
                        }
                        if let Some(err) = guard.take_error()
                            && let Ok(mut slot) = error_clone.lock()
                        {
                            slot.get_or_insert(err);
                        }
                    }
                }
                let mut wrote_any = false;
                while let Some(frame) = consumer.try_pop() {
                    if let Ok(mut guard) = sink.lock() {
                        guard.write(frame.wample, frame.track, frame.sample);
                        if let Some(err) = guard.take_error()
                            && let Ok(mut slot) = error_clone.lock()
                        {
                            slot.get_or_insert(err);
                        }
                        wrote_any = true;
                    }
                }
                let requested = flush_requested_clone.load(Ordering::SeqCst);
                while seen_flush_requests < requested {
                    if let Ok(mut guard) = sink.lock() {
                        guard.flush();
                        if let Some(err) = guard.take_error()
                            && let Ok(mut slot) = error_clone.lock()
                        {
                            slot.get_or_insert(err);
                        }
                    }
                    seen_flush_requests += 1;
                    if let Ok(mut state) = flush_state_clone.0.lock() {
                        state.completed = seen_flush_requests;
                        flush_state_clone.1.notify_all();
                    }
                }

                let cmd = command_clone
                    .lock()
                    .map(|guard| *guard)
                    .unwrap_or(CaptureWriterCommand::Stop);
                if cmd == CaptureWriterCommand::Stop {
                    if let Ok(mut edits) = locate_edits_clone.lock()
                        && !edits.is_empty()
                    {
                        let pending = std::mem::take(&mut *edits);
                        if let Ok(mut guard) = sink.lock() {
                            for (index, wamples) in pending {
                                guard.stage_locate_edit(index, wamples);
                            }
                            if let Some(err) = guard.take_error()
                                && let Ok(mut slot) = error_clone.lock()
                            {
                                slot.get_or_insert(err);
                            }
                        }
                    }
                    while let Some(frame) = consumer.try_pop() {
                        if let Ok(mut guard) = sink.lock() {
                            guard.write(frame.wample, frame.track, frame.sample);
                            if let Some(err) = guard.take_error()
                                && let Ok(mut slot) = error_clone.lock()
                            {
                                slot.get_or_insert(err);
                            }
                        }
                    }
                    if let Ok(mut guard) = sink.lock() {
                        guard.flush();
                        if let Some(err) = guard.take_error()
                            && let Ok(mut slot) = error_clone.lock()
                        {
                            slot.get_or_insert(err);
                        }
                    }
                    let requested = flush_requested_clone.load(Ordering::SeqCst);
                    let completed = requested.max(seen_flush_requests);
                    if let Ok(mut state) = flush_state_clone.0.lock() {
                        state.completed = completed;
                        flush_state_clone.1.notify_all();
                    }
                    break;
                }
                if !wrote_any {
                    thread::sleep(Duration::from_millis(1));
                }
            }
        });
        Self {
            command,
            flush_requested,
            flush_state,
            error,
            handle: Some(handle),
        }
    }

    pub fn flush_and_wait(&self) -> Result<(), String> {
        let target = self.flush_requested.fetch_add(1, Ordering::SeqCst) + 1;
        let (lock, cv) = &*self.flush_state;
        let mut state = lock
            .lock()
            .map_err(|_| "capture writer flush lock poisoned".to_owned())?;
        while state.completed < target {
            state = cv
                .wait(state)
                .map_err(|_| "capture writer flush lock poisoned".to_owned())?;
        }
        Ok(())
    }

    pub fn take_error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|mut slot| slot.take())
    }

    pub fn stop(&mut self) -> Result<(), String> {
        if let Ok(mut guard) = self.command.lock() {
            *guard = CaptureWriterCommand::Stop;
        } else {
            return Err("capture writer command lock poisoned".to_owned());
        }
        if let Some(handle) = self.handle.take() {
            handle
                .join()
                .map_err(|_| "capture writer thread panicked".to_owned())?;
        }
        Ok(())
    }
}

impl Drop for CaptureWriter {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
#[path = "realtime/tests.rs"]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PlaybackPrefetchLoop {
    start: u32,
    end: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaybackPrefetchCommand {
    Run {
        start: u32,
        generation: u64,
        loop_bounds: Option<PlaybackPrefetchLoop>,
    },
    Stop,
}

fn prefetch_loop_bounds(loop_start: u32, loop_end: u32) -> Option<PlaybackPrefetchLoop> {
    (loop_start < loop_end).then_some(PlaybackPrefetchLoop {
        start: loop_start,
        end: loop_end,
    })
}

fn normalized_prefetch_wample(wample: u32, loop_bounds: Option<PlaybackPrefetchLoop>) -> u32 {
    let Some(bounds) = loop_bounds else {
        return wample;
    };
    if bounds.end <= bounds.start || wample < bounds.end {
        return wample;
    }
    bounds.start + ((wample - bounds.start) % (bounds.end - bounds.start))
}

fn next_prefetch_wample(wample: u32, loop_bounds: Option<PlaybackPrefetchLoop>) -> u32 {
    let Some(bounds) = loop_bounds else {
        return wample.saturating_add(1);
    };
    if bounds.end <= bounds.start || wample < bounds.start {
        return wample.saturating_add(1);
    }
    let span = bounds.end - bounds.start;
    bounds.start + (((wample - bounds.start).saturating_add(1)) % span)
}

pub struct PlaybackPrefetcher {
    command: Arc<Mutex<PlaybackPrefetchCommand>>,
    error: Arc<Mutex<Option<String>>>,
    handle: Option<JoinHandle<()>>,
}

impl PlaybackPrefetcher {
    pub fn spawn(
        source: Box<dyn crate::playback::WampleSource>,
        producer: crate::audio_frame_ring::AudioFrameProducer,
        start_wample: u32,
        generation: u64,
    ) -> Self {
        Self::spawn_inner(source, producer, start_wample, generation, None)
    }

    pub fn spawn_looping(
        source: Box<dyn crate::playback::WampleSource>,
        producer: crate::audio_frame_ring::AudioFrameProducer,
        start_wample: u32,
        generation: u64,
        loop_start: u32,
        loop_end: u32,
    ) -> Self {
        Self::spawn_inner(
            source,
            producer,
            start_wample,
            generation,
            prefetch_loop_bounds(loop_start, loop_end),
        )
    }

    fn spawn_inner(
        mut source: Box<dyn crate::playback::WampleSource>,
        mut producer: crate::audio_frame_ring::AudioFrameProducer,
        start_wample: u32,
        generation: u64,
        loop_bounds: Option<PlaybackPrefetchLoop>,
    ) -> Self {
        let command = Arc::new(Mutex::new(PlaybackPrefetchCommand::Run {
            start: start_wample,
            generation,
            loop_bounds,
        }));
        let command_clone = Arc::clone(&command);
        let error = Arc::new(Mutex::new(None));
        let error_clone = Arc::clone(&error);
        let handle = thread::spawn(move || {
            let tracks = source.tracks();
            let bits = source.bits();
            let scale = 2f32.powi(i32::from(bits) - 1);
            let mut pos = start_wample;
            let mut generation = generation;
            let mut active_loop = loop_bounds;
            let mut last_command = PlaybackPrefetchCommand::Run {
                start: start_wample,
                generation,
                loop_bounds,
            };
            let mut frame = vec![0.0f32; tracks];
            loop {
                let cmd = command_clone
                    .lock()
                    .map(|g| *g)
                    .unwrap_or(PlaybackPrefetchCommand::Stop);
                if cmd != last_command {
                    match cmd {
                        PlaybackPrefetchCommand::Stop => break,
                        PlaybackPrefetchCommand::Run {
                            start,
                            generation: cmd_generation,
                            loop_bounds: cmd_loop,
                        } => {
                            generation = cmd_generation;
                            pos = start;
                            active_loop = cmd_loop;
                        }
                    }
                    last_command = cmd;
                }
                pos = normalized_prefetch_wample(pos, active_loop);
                if pos >= source.wamples() {
                    thread::sleep(Duration::from_millis(2));
                    continue;
                }
                if let Err(err) = source.read_frame_f32(pos, &mut frame, scale) {
                    if let Ok(mut slot) = error_clone.lock() {
                        slot.get_or_insert(err.to_string());
                    }
                    thread::sleep(Duration::from_millis(2));
                    continue;
                }
                if producer.try_push_frame(pos, generation, &frame) {
                    pos = next_prefetch_wample(pos, active_loop);
                } else {
                    thread::sleep(Duration::from_millis(1));
                }
            }
        });
        Self {
            command,
            error,
            handle: Some(handle),
        }
    }

    pub fn seek(&self, start_wample: u32, generation: u64) {
        self.set_run(start_wample, generation, None);
    }

    pub fn seek_looping(&self, start_wample: u32, generation: u64, loop_start: u32, loop_end: u32) {
        self.set_run(
            start_wample,
            generation,
            prefetch_loop_bounds(loop_start, loop_end),
        );
    }

    fn set_run(
        &self,
        start_wample: u32,
        generation: u64,
        loop_bounds: Option<PlaybackPrefetchLoop>,
    ) {
        if let Ok(mut guard) = self.command.lock() {
            *guard = PlaybackPrefetchCommand::Run {
                start: start_wample,
                generation,
                loop_bounds,
            };
        }
    }

    pub fn take_error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|mut slot| slot.take())
    }

    pub fn stop(&mut self) -> Result<(), String> {
        if let Ok(mut guard) = self.command.lock() {
            *guard = PlaybackPrefetchCommand::Stop;
        } else {
            return Err("playback prefetch command lock poisoned".to_owned());
        }
        if let Some(handle) = self.handle.take() {
            handle
                .join()
                .map_err(|_| "playback prefetch thread panicked".to_owned())?;
        }
        Ok(())
    }
}

impl Drop for PlaybackPrefetcher {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
