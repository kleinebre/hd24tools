use crate::error::SectorError;
use crate::sector::{SECTOR_SIZE, SectorSource};

/// A table of bits stored as big-endian 32-bit words.
///
/// Bits are numbered least-significant-bit first within each word and words are
/// consumed in order, matching the ADAT FST usage tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitTable {
    data: Vec<u8>,
}

impl BitTable {
    pub fn from_bytes(data: Vec<u8>) -> Self {
        Self { data }
    }

    /// Read `sectors` sectors starting at `start_sector` into a bit table.
    pub fn read(
        source: &mut impl SectorSource,
        start_sector: u32,
        sectors: u32,
    ) -> Result<Self, SectorError> {
        if sectors == 0 {
            return Err(SectorError::InvalidMetadata("table has zero sectors"));
        }
        let length = (sectors as usize)
            .checked_mul(SECTOR_SIZE)
            .ok_or(SectorError::InvalidMetadata("table is too large"))?;
        let mut data = vec![0u8; length];
        source.read_sectors(start_sector as u64, &mut data)?;
        Ok(Self { data })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    pub fn word_count(&self) -> usize {
        self.data.len() / 4
    }

    pub fn bit_len(&self) -> usize {
        self.word_count() * 32
    }

    pub fn is_empty(&self) -> bool {
        self.bit_len() == 0
    }

    pub fn words(&self) -> impl Iterator<Item = u32> + '_ {
        self.data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_be_bytes(*word))
    }

    pub fn word(&self, index: usize) -> Option<u32> {
        let start = index.checked_mul(4)?;
        let bytes = self.data.get(start..start + 4)?;
        Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn get(&self, index: usize) -> Option<bool> {
        let word = self.word(index / 32)?;
        Some((word >> (index % 32)) & 1 != 0)
    }

    /// Set a bit, returning its previous value or `None` if out of range.
    pub fn set(&mut self, index: usize, value: bool) -> Option<bool> {
        let word_index = index / 32;
        let bit = index % 32;
        let start = word_index.checked_mul(4)?;
        let bytes = self.data.get(start..start + 4)?;
        let mut word = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let previous = (word >> bit) & 1 != 0;
        if value {
            word |= 1 << bit;
        } else {
            word &= !(1 << bit);
        }
        self.data[start..start + 4].copy_from_slice(&word.to_be_bytes());
        Some(previous)
    }

    pub fn count_set_bits(&self) -> u64 {
        self.words().map(|word| word.count_ones() as u64).sum()
    }

    /// Sum of all 32-bit words, modulo 2^32.
    pub fn checksum(&self) -> u32 {
        self.words().fold(0u32, |sum, word| sum.wrapping_add(word))
    }
}
