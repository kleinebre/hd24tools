use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const ORDERING: Ordering = Ordering::SeqCst;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AudioFrameRingStats {
    pub capacity_frames: usize,
    pub used_frames: usize,
    pub overruns: u64,
    pub underruns: u64,
}

struct Storage {
    data: Box<[std::cell::UnsafeCell<f32>]>,
    wamples: Box<[std::cell::UnsafeCell<u32>]>,
    generations: Box<[std::cell::UnsafeCell<u64>]>,
    capacity_frames: usize,
    channels: usize,
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
    overruns: AtomicU64,
    underruns: AtomicU64,
}

unsafe impl Sync for Storage {}

impl Storage {
    fn used(&self) -> usize {
        let head = self.head.load(ORDERING);
        let tail = self.tail.load(ORDERING);
        head.wrapping_sub(tail).min(self.capacity_frames)
    }

    fn stats(&self) -> AudioFrameRingStats {
        AudioFrameRingStats {
            capacity_frames: self.capacity_frames,
            used_frames: self.used(),
            overruns: self.overruns.load(ORDERING),
            underruns: self.underruns.load(ORDERING),
        }
    }
}

pub struct AudioFrameRing {
    shared: Arc<Storage>,
}

impl AudioFrameRing {
    pub fn try_new(capacity_frames: usize, channels: usize) -> Option<Self> {
        if capacity_frames == 0 || channels == 0 {
            return None;
        }
        let capacity_frames = capacity_frames.checked_next_power_of_two()?;
        let slots = capacity_frames.checked_mul(channels)?;
        let data = std::iter::repeat_with(|| std::cell::UnsafeCell::new(0.0f32))
            .take(slots)
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let wamples = std::iter::repeat_with(|| std::cell::UnsafeCell::new(0u32))
            .take(capacity_frames)
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let generations = std::iter::repeat_with(|| std::cell::UnsafeCell::new(0u64))
            .take(capacity_frames)
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Some(Self {
            shared: Arc::new(Storage {
                data,
                wamples,
                generations,
                capacity_frames,
                channels,
                mask: capacity_frames - 1,
                head: AtomicUsize::new(0),
                tail: AtomicUsize::new(0),
                overruns: AtomicU64::new(0),
                underruns: AtomicU64::new(0),
            }),
        })
    }

    pub fn split(self) -> (AudioFrameProducer, AudioFrameConsumer) {
        (
            AudioFrameProducer {
                shared: Arc::clone(&self.shared),
            },
            AudioFrameConsumer {
                shared: self.shared,
            },
        )
    }
}

pub struct AudioFrameProducer {
    shared: Arc<Storage>,
}

impl AudioFrameProducer {
    pub fn try_push_frame(&mut self, wample: u32, generation: u64, frame: &[f32]) -> bool {
        if frame.len() != self.shared.channels {
            return false;
        }
        let head = self.shared.head.load(ORDERING);
        let tail = self.shared.tail.load(ORDERING);
        if head.wrapping_sub(tail) >= self.shared.capacity_frames {
            self.shared.overruns.fetch_add(1, ORDERING);
            return false;
        }
        let slot = head & self.shared.mask;
        let index = slot * self.shared.channels;
        unsafe {
            *self.shared.wamples[slot].get() = wample;
            *self.shared.generations[slot].get() = generation;
        }
        for (i, sample) in frame.iter().enumerate() {
            unsafe {
                *self.shared.data[index + i].get() = *sample;
            }
        }
        self.shared.head.store(head.wrapping_add(1), ORDERING);
        true
    }

    pub fn stats(&self) -> AudioFrameRingStats {
        self.shared.stats()
    }
}

pub struct AudioFrameConsumer {
    shared: Arc<Storage>,
}

impl AudioFrameConsumer {
    pub fn try_pop_frame(
        &mut self,
        wample: &mut u32,
        generation: &mut u64,
        out: &mut [f32],
    ) -> bool {
        if out.len() != self.shared.channels {
            return false;
        }
        let tail = self.shared.tail.load(ORDERING);
        let head = self.shared.head.load(ORDERING);
        if tail == head {
            self.shared.underruns.fetch_add(1, ORDERING);
            return false;
        }
        let slot = tail & self.shared.mask;
        let index = slot * self.shared.channels;
        *wample = unsafe { *self.shared.wamples[slot].get() };
        *generation = unsafe { *self.shared.generations[slot].get() };
        for (i, sample) in out.iter_mut().enumerate() {
            *sample = unsafe { *self.shared.data[index + i].get() };
        }
        self.shared.tail.store(tail.wrapping_add(1), ORDERING);
        true
    }

    pub fn clear(&mut self) {
        let head = self.shared.head.load(ORDERING);
        self.shared.tail.store(head, ORDERING);
    }

    pub fn stats(&self) -> AudioFrameRingStats {
        self.shared.stats()
    }
}

#[cfg(test)]
#[path = "audio_frame_ring/tests.rs"]
mod tests;
