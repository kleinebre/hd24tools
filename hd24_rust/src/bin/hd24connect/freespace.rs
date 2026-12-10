//! Recorder free-space display formatting.
//!
//! The two small seven-segment digits show the closest useful unit: whole
//! minutes below one hour, fractional hours up to ten hours, and whole hours
//! above that. Pure formatting lives here so it can be tested without FLTK.

use hd24_rust::catalog::DriveCatalog;

/// Unit selected for the two-digit recorder free-space display.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FreeSpaceUnit {
    Hours,
    Minutes,
}

/// Digits and unit for the recorder free-space display.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FreeSpaceDisplay {
    pub left: u8,
    pub right: u8,
    pub unit: FreeSpaceUnit,
    pub decimal_point: bool,
}

impl FreeSpaceDisplay {
    /// Format free bytes using the current song rate and track count.
    pub fn from_free_bytes(free_bytes: u64, rate: u32, tracks: u32) -> Self {
        let seconds = DriveCatalog::free_seconds_for_bytes(free_bytes, rate, tracks);
        Self::from_seconds(seconds)
    }

    /// Format an available recording duration in seconds.
    pub fn from_seconds(seconds: u64) -> Self {
        const HOUR: u64 = 3600;
        const TEN_HOURS: u64 = 10 * HOUR;

        if seconds >= TEN_HOURS {
            let hours = (seconds / HOUR).min(99) as u8;
            return Self {
                left: hours / 10,
                right: hours % 10,
                unit: FreeSpaceUnit::Hours,
                decimal_point: false,
            };
        }
        if seconds >= HOUR {
            let tenths = (seconds / 360).min(99) as u8;
            return Self {
                left: tenths / 10,
                right: tenths % 10,
                unit: FreeSpaceUnit::Hours,
                decimal_point: true,
            };
        }
        let minutes = (seconds / 60).min(99) as u8;
        Self {
            left: minutes / 10,
            right: minutes % 10,
            unit: FreeSpaceUnit::Minutes,
            decimal_point: false,
        }
    }
}

#[cfg(test)]
#[path = "freespace/tests.rs"]
mod tests;
