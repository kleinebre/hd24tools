/// Read a big-endian `u32` from the editable ADAT FST representation.
pub(crate) fn read_u32_be(buffer: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        buffer[offset],
        buffer[offset + 1],
        buffer[offset + 2],
        buffer[offset + 3],
    ])
}

/// Read a big-endian `i32` from the editable ADAT FST representation.
pub(crate) fn read_i32_be(buffer: &[u8], offset: usize) -> i32 {
    i32::from_be_bytes([
        buffer[offset],
        buffer[offset + 1],
        buffer[offset + 2],
        buffer[offset + 3],
    ])
}

/// Convert a null-terminated byte field to a lossy UTF-8 string.
pub(crate) fn name_to_string(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).to_string()
}

/// Combine an eight-byte short name with its FST 1.0 trailing characters.
pub(crate) fn legacy_name(short_name: &[u8; 8], tail: &[u8; 2]) -> String {
    let base = name_to_string(short_name);
    if base.len() == short_name.len() {
        format!("{base}{}", name_to_string(tail))
    } else {
        base
    }
}
