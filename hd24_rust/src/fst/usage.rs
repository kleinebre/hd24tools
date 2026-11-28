use crate::error::SectorError;
use crate::fst::bit_table::BitTable;
use crate::sector::SectorSource;

/// Song entry usage table: one bit per song entry, set when the entry is in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongEntryUsageTable {
    bits: BitTable,
}

impl SongEntryUsageTable {
    pub fn from_bits(bits: BitTable) -> Self {
        Self { bits }
    }

    pub fn read(
        source: &mut impl SectorSource,
        start_sector: u32,
        sectors: u32,
    ) -> Result<Self, SectorError> {
        Ok(Self {
            bits: BitTable::read(source, start_sector, sectors)?,
        })
    }

    pub fn bits(&self) -> &BitTable {
        &self.bits
    }

    pub fn capacity(&self) -> usize {
        self.bits.bit_len()
    }

    pub fn is_used(&self, song_entry: u32) -> bool {
        self.bits.get(song_entry as usize).unwrap_or(false)
    }

    pub fn used_count(&self) -> u64 {
        self.bits.count_set_bits()
    }
}

/// Drive usage table: one bit per cluster, plus a checksum word at the end.
///
/// The final 32-bit word is a checksum such that the sum of all words in the
/// table is zero (modulo 2^32).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveUsageTable {
    bits: BitTable,
}

impl DriveUsageTable {
    pub fn from_bits(bits: BitTable) -> Self {
        Self { bits }
    }

    pub fn read(
        source: &mut impl SectorSource,
        start_sector: u32,
        sectors: u32,
    ) -> Result<Self, SectorError> {
        Ok(Self {
            bits: BitTable::read(source, start_sector, sectors)?,
        })
    }

    pub fn bits(&self) -> &BitTable {
        &self.bits
    }

    /// Number of clusters that can be represented (checksum word excluded).
    pub fn capacity(&self) -> usize {
        self.bits.word_count().saturating_sub(1) * 32
    }

    pub fn is_cluster_used(&self, cluster: u32) -> bool {
        let index = cluster as usize;
        if index >= self.capacity() {
            return false;
        }
        self.bits.get(index).unwrap_or(false)
    }

    /// First cluster in the first completely free 32-cluster word at or after
    /// `start_cluster`.
    ///
    /// This mirrors the HD24 allocation search, which allocates whole words.
    /// The checksum word is never considered.
    pub fn next_free_cluster(&self, start_cluster: u32) -> Option<u32> {
        let words = self.bits.word_count().saturating_sub(1);
        if words == 0 {
            return None;
        }
        let start_word = (start_cluster as usize / 32) % words;
        for offset in 0..words {
            let word = (start_word + offset) % words;
            if self.bits.word(word) == Some(0) {
                return (word as u32).checked_mul(32);
            }
        }
        None
    }

    /// Number of used clusters (checksum word excluded).
    pub fn used_clusters(&self) -> u64 {
        let words = self.bits.word_count().saturating_sub(1);
        self.bits
            .words()
            .take(words)
            .map(|word| word.count_ones() as u64)
            .sum()
    }

    /// Number of used clusters among the first `cluster_count` clusters.
    pub fn used_clusters_within(&self, cluster_count: u32) -> u64 {
        (0..cluster_count)
            .filter(|cluster| self.bits.get(*cluster as usize) == Some(true))
            .count() as u64
    }

    pub fn checksum(&self) -> u32 {
        self.bits.checksum()
    }

    pub fn checksum_valid(&self) -> bool {
        self.checksum() == 0
    }
}
