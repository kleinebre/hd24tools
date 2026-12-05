use std::cell::UnsafeCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const ORDERING: Ordering = Ordering::SeqCst;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameRingStats {
    pub capacity: usize,
    pub used: usize,
    pub overruns: u64,
    pub underruns: u64,
}

struct RingStorage<T> {
    slots: Box<[UnsafeCell<T>]>,
    capacity: usize,
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
    overruns: AtomicU64,
    underruns: AtomicU64,
}

unsafe impl<T: Send> Sync for RingStorage<T> {}

impl<T> RingStorage<T> {
    fn used(&self) -> usize {
        let head = self.head.load(ORDERING);
        let tail = self.tail.load(ORDERING);
        head.wrapping_sub(tail).min(self.capacity)
    }

    fn stats(&self) -> FrameRingStats {
        FrameRingStats {
            capacity: self.capacity,
            used: self.used(),
            overruns: self.overruns.load(ORDERING),
            underruns: self.underruns.load(ORDERING),
        }
    }
}

pub struct FrameRing<T> {
    shared: Arc<RingStorage<T>>,
}

impl<T> FrameRing<T> {
    pub fn capacity(&self) -> usize {
        self.shared.capacity
    }

    pub fn len(&self) -> usize {
        self.shared.used()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn split(self) -> (FrameRingProducer<T>, FrameRingConsumer<T>) {
        let producer = FrameRingProducer {
            shared: Arc::clone(&self.shared),
        };
        let consumer = FrameRingConsumer {
            shared: self.shared,
        };
        (producer, consumer)
    }
}

impl<T: Copy + Send> FrameRing<T> {
    pub fn try_new(capacity_frames: usize, initial: T) -> Option<Self> {
        if capacity_frames == 0 {
            return None;
        }
        let capacity = capacity_frames.checked_next_power_of_two()?;
        let slots = std::iter::repeat_with(|| UnsafeCell::new(initial))
            .take(capacity)
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Some(Self {
            shared: Arc::new(RingStorage {
                slots,
                capacity,
                mask: capacity - 1,
                head: AtomicUsize::new(0),
                tail: AtomicUsize::new(0),
                overruns: AtomicU64::new(0),
                underruns: AtomicU64::new(0),
            }),
        })
    }
}

pub struct FrameRingProducer<T> {
    shared: Arc<RingStorage<T>>,
}

impl<T: Copy + Send> FrameRingProducer<T> {
    pub fn try_push(&mut self, value: T) -> Result<(), T> {
        let head = self.shared.head.load(ORDERING);
        let tail = self.shared.tail.load(ORDERING);
        if head.wrapping_sub(tail) >= self.shared.capacity {
            self.shared.overruns.fetch_add(1, ORDERING);
            return Err(value);
        }
        let index = head & self.shared.mask;
        unsafe {
            *self.shared.slots[index].get() = value;
        }
        self.shared.head.store(head.wrapping_add(1), ORDERING);
        Ok(())
    }

    pub fn capacity(&self) -> usize {
        self.shared.capacity
    }

    pub fn len(&self) -> usize {
        self.shared.used()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn stats(&self) -> FrameRingStats {
        self.shared.stats()
    }
}

pub struct FrameRingConsumer<T> {
    shared: Arc<RingStorage<T>>,
}

impl<T: Copy + Send> FrameRingConsumer<T> {
    pub fn try_pop(&mut self) -> Option<T> {
        let tail = self.shared.tail.load(ORDERING);
        let head = self.shared.head.load(ORDERING);
        if tail == head {
            self.shared.underruns.fetch_add(1, ORDERING);
            return None;
        }
        let index = tail & self.shared.mask;
        let value = unsafe { *self.shared.slots[index].get() };
        self.shared.tail.store(tail.wrapping_add(1), ORDERING);
        Some(value)
    }

    pub fn capacity(&self) -> usize {
        self.shared.capacity
    }

    pub fn len(&self) -> usize {
        self.shared.used()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn stats(&self) -> FrameRingStats {
        self.shared.stats()
    }
}

#[cfg(test)]
#[path = "realtime_ring/tests.rs"]
mod tests;
