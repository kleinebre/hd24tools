use crate::fst::checksum::{
    finalize_metadata_block_at, metadata_block_checksum_valid, metadata_block_word_sum,
};
use crate::sector::SECTOR_SIZE;

#[test]
fn finalize_metadata_block_sets_zero_word_sum_and_signature() {
    let mut buffer = [0x5au8; SECTOR_SIZE];
    finalize_metadata_block_at(&mut buffer, 0, 0x1234).unwrap();

    assert_eq!(metadata_block_word_sum(&buffer), 0);
    assert!(metadata_block_checksum_valid(&buffer));
    assert_eq!(
        buffer[SECTOR_SIZE - 8..SECTOR_SIZE - 4],
        [0xed, 0xcb, 0x12, 0x34]
    );
}

#[test]
fn finalize_metadata_block_at_only_finalizes_the_tail_block() {
    let mut buffer = vec![0x11u8; 7 * SECTOR_SIZE];
    let prefix = buffer[..2 * SECTOR_SIZE].to_vec();

    finalize_metadata_block_at(&mut buffer, 2 * SECTOR_SIZE, 0x77).unwrap();

    assert_eq!(buffer[..2 * SECTOR_SIZE], prefix);
    assert_eq!(metadata_block_word_sum(&buffer[2 * SECTOR_SIZE..]), 0);
    assert!(metadata_block_checksum_valid(&buffer[2 * SECTOR_SIZE..]));
}

#[test]
fn finalize_metadata_block_is_idempotent() {
    let mut buffer = [0x33u8; SECTOR_SIZE];
    finalize_metadata_block_at(&mut buffer, 0, 0x14).unwrap();
    let first = buffer;

    finalize_metadata_block_at(&mut buffer, 0, 0x14).unwrap();

    assert_eq!(buffer, first);
}

#[test]
fn finalize_metadata_block_rejects_invalid_layouts() {
    let mut short = [0u8; 4];
    assert!(finalize_metadata_block_at(&mut short, 0, 0).is_err());

    let mut unaligned = [0u8; 6];
    assert!(finalize_metadata_block_at(&mut unaligned, 0, 0).is_err());

    let mut buffer = [0u8; SECTOR_SIZE];
    assert!(finalize_metadata_block_at(&mut buffer, SECTOR_SIZE, 0).is_err());
}

#[test]
fn metadata_block_checksum_valid_detects_corruption() {
    let mut buffer = [0u8; SECTOR_SIZE];
    finalize_metadata_block_at(&mut buffer, 0, 0).unwrap();
    assert!(metadata_block_checksum_valid(&buffer));

    buffer[10] ^= 1;
    assert!(!metadata_block_checksum_valid(&buffer));
}
