use crate::error::SectorError;

pub fn metadata_block_word_sum(buffer: &[u8]) -> u32 {
    let mut sum = 0u32;
    for word in buffer.as_chunks::<4>().0 {
        sum = sum.wrapping_add(u32::from_be_bytes(*word));
    }
    sum
}

pub fn metadata_block_checksum_valid(buffer: &[u8]) -> bool {
    buffer.len() >= 8 && buffer.len().is_multiple_of(4) && metadata_block_word_sum(buffer) == 0
}

pub fn finalize_metadata_block_at(
    buffer: &mut [u8],
    start_offset: usize,
    start_sector: u32,
) -> Result<(), SectorError> {
    if !start_offset.is_multiple_of(4) {
        return Err(SectorError::InvalidMetadata(
            "metadata block offset is not word aligned",
        ));
    }
    let Some(tail) = buffer.get_mut(start_offset..) else {
        return Err(SectorError::InvalidMetadata(
            "metadata block offset is outside the buffer",
        ));
    };
    if tail.len() < 8 || !tail.len().is_multiple_of(4) {
        return Err(SectorError::InvalidMetadata("metadata block is too small"));
    }

    let low = (start_sector & 0xff) as u8;
    let high = ((start_sector >> 8) & 0xff) as u8;
    let end = tail.len();
    tail[end - 8] = !high;
    tail[end - 7] = !low;
    tail[end - 6] = high;
    tail[end - 5] = low;
    tail[end - 4..].fill(0);

    let sum = metadata_block_word_sum(&tail[..end - 4]);
    tail[end - 4..].copy_from_slice(&0u32.wrapping_sub(sum).to_be_bytes());
    Ok(())
}

#[cfg(test)]
#[path = "checksum/tests.rs"]
mod tests;
