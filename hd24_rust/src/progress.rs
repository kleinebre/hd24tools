use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferProgress {
    pub completed_bytes: u64,
    pub total_bytes: u64,
}

impl TransferProgress {
    pub fn percent(&self) -> u32 {
        if self.total_bytes == 0 {
            return 0;
        }
        let value = (u128::from(self.completed_bytes) * 100) / u128::from(self.total_bytes);
        u32::try_from(value.min(100)).unwrap_or(100)
    }
}

#[derive(Debug, Clone, Default)]
pub struct TransferController {
    cancelled: Arc<AtomicBool>,
}

impl TransferController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
#[path = "progress/tests.rs"]
mod tests;
